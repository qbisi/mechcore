#!/usr/bin/env python3
"""Extract what a released battle skill does (`commander_skill_effects.json`).

    python3 scripts/extract/extract-commander-skill-effects.py [--build BUILD] [--check]

Read through `scripts/build_data.py` from the `CommanderSkillGroupData` object
of `level0`. A released skill is `CommanderSkillReleaseState` over its row:
`CSRS_Prepare` waits `startTime - subEffectMoveTime`, `CSRS_Perform` activates
its sub-effect, which falls from `subEffectMoveSpeed x min(startTime,
subEffectMoveTime)` above the ground at that speed, and its landing asks
`CommanderSkillSubEffectController` for what it does. A row of
`buffCommanderSkills` writes the `buffDatas` row its `subEffectBuffID` names on
every unit within `effectRange`, of either side. `docs/rules/battle_skill.md`
states what each field does.

Only the skills a standard 1v1 side can hold are written
(`extract_prices.standard_commander_skills`). The table holds the rows the
simulator fights: the buff skills whose buff
moves only what the table carries, a slow, a rate on the damage taken,
invincibility and disabled technology, and every
support skill, which `SupportUnitSystem` summons units for, and every shield
skill, whose landing stands a shield of `AdvancedEnergyShieldSystem`, and every
damage skill, which strikes one circle or scatters several. The script
refuses a buff row when its buff moves anything else, and a support row that
places its summons at set offsets.

A time, a distance, a speed and a rate are the FPoint Q32.32 raw integers the
build stores, with a comment reading each one; the rest are plain integers.
"""

import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import build_data  # noqa: E402
from build_data import raw  # noqa: E402
import catalog_metadata  # noqa: E402
from extract_prices import standard_commander_skills  # noqa: E402

OUTPUT = catalog_metadata.extract_dir() / "commander_skill_effects.json"
# The Electromagnetic Impact's buff, which every row here writes.
BUFF = 200001

# (field in the row, name here). What is left out is the panel's (icon,
# description, story, audio, prices, the rounds a skill can be dealt in, and
# `scope`, when the card may be used), and what
# `CommanderSkillData.PreProcess` overwrites for a circle (`subEffectCount`,
# `subEffectRange`, `subEffectIntervalTime`). `subEffectDefaultHeight` is where
# a sub-effect's fall stops and the fall starts that much higher, so it moves
# nothing the fight reads. `energyShieldDamage` is what `CS_Buff`, a damage
# modifier, adds to its hit on a shield, and `isCrossAdvancedShield` whether
# its fall passes shields.
INTEGERS = (
    ("effectRangeType", "effect_range_type"),
    ("effectType", "effect_type"),
    ("subEffectDamage", "sub_effect_damage"),
    ("energyShieldDamage", "energy_shield_damage"),
)
FIXED = (
    ("startTime", "start_time"),
    ("effectRange", "effect_range"),
    ("subEffectMoveSpeed", "sub_effect_move_speed"),
    ("subEffectMoveTime", "sub_effect_move_time"),
)
# The buff's fields the fight reads; every other rate has to be zero, and the
# script refuses the row when one is not. `isClearSelfBuffWhenDisableTech`
# is about the buff a unit wrote on itself, never one a skill writes.
BUFF_RATES = {
    "speedChangeRate": "move_speed_rate",
    "amplifyDamageRate": "amplify_damage_rate",
    "lifeChangeRate": "life_change_rate",
    "stepTime": "step_time",
}
BUFF_OPTIONAL_RATES = {
    "attackRangeChangeRate": "attack_range_rate",
    "extraAttackRangeChangeRate": "extra_attack_range_rate",
}
BUFF_FLAGS = (
    ("isAdditiveMode", "additive"),
    ("debuff", "debuff"),
    ("disableTechnology", "disable_technology"),
    ("invincible", "invincible"),
    ("canAffectConstruction", "can_affect_construction"),
    ("canAffectTower", "can_affect_tower"),
)
BUFF_ZERO = (
    "maxLifeChangeRate", "lifeChangeDisposableValue",
    "currentLifeDisposableChangeRate", "speedChangeValue", "attackDurationChangeRate",
    "extraAttackDurationChangeRate", "damageChangeRate",
    "attackRangeChangeValue", "extraAttackRangeChangeValue",
    "summonUnitID", "freeze", "disableRecover",
    "isAdditiveEffect", "isDeadingLeavingRangeItem", "disableSkill",
)


def kept(row, standard):
    """A row a standard side can hold, and no test data."""
    return not row.get("isTestData") and row["id"] in standard


def carried(buff):
    """Whether the table carries every field the buff moves."""
    return not any(raw(buff.get(field, 0)) for field in BUFF_ZERO)


def base_entry(row):
    entry = {"id": row["id"]}
    if row.get("name"):
        entry["name"] = row["name"]
    return entry


def buff_data(buff):
    if not carried(buff):
        moving = [field for field in BUFF_ZERO if raw(buff.get(field, 0))]
        raise SystemExit(f"buff {buff['id']} moves {moving}, which this table does not carry")
    entry = base_entry(buff)
    entry["divide"] = buff.get("buffDivide", 0)
    entry["duration"] = raw(buff["duration"])
    for field, name in BUFF_FLAGS:
        entry[name] = bool(buff.get(field, False))
    for field, name in BUFF_RATES.items():
        entry[name] = raw(buff.get(field, 0))
    for field, name in BUFF_OPTIONAL_RATES.items():
        value = raw(buff.get(field, 0))
        if value:
            entry[name] = value
    return entry


# A support skill's row: what it summons, how many and how often, and how
# the summons appear. `positions` has to be empty: a row that places its
# summons at set offsets takes another path the fight does not read.
SUPPORT_INTEGERS = (
    ("effectRangeType", "effect_range_type"),
    ("effectType", "effect_type"),
    ("unitID", "unit_type_id"),
    ("maxCount", "max_count"),
    ("createCountPerTime", "create_count_per_time"),
    ("maxBatch", "max_batch"),
    ("appearType", "appear_type"),
)
SUPPORT_FIXED = (
    ("startTime", "start_time"),
    ("effectRange", "effect_range"),
    ("subEffectMoveSpeed", "sub_effect_move_speed"),
    ("subEffectMoveTime", "sub_effect_move_time"),
    ("createInterval", "create_interval"),
)


def support_skills_data(group, standard):
    out = []
    for row in group["supportUnitCommanderSkills"]:
        if not kept(row, standard):
            continue
        if row["positions"]:
            raise SystemExit(f"support skill {row['id']} places its summons at {row['positions']}")
        entry = base_entry(row)
        for field, name in SUPPORT_INTEGERS:
            entry[name] = row[field]
        for field, name in SUPPORT_FIXED:
            entry[name] = raw(row[field])
        out.append(entry)
    return out


# A shield skill's row: when its shield lands and what the shield holds. Its
# `subEffectDefaultHeight` is where the fall stops, which moves nothing the
# fight reads, and `isCrossAdvancedShield` is never read: `CS_EnergyShield`
# crosses shields whatever its row says.
SHIELD_INTEGERS = (
    ("effectRangeType", "effect_range_type"),
    ("effectType", "effect_type"),
    ("energy", "energy"),
)
SHIELD_FIXED = (
    ("startTime", "start_time"),
    ("effectRange", "effect_range"),
    ("subEffectMoveSpeed", "sub_effect_move_speed"),
    ("subEffectMoveTime", "sub_effect_move_time"),
)


def shield_skills_data(group, standard):
    out = []
    for row in group["energyShieldCommanderSkills"]:
        if not kept(row, standard):
            continue
        entry = base_entry(row)
        for field, name in SHIELD_INTEGERS:
            entry[name] = row[field]
        for field, name in SHIELD_FIXED:
            entry[name] = raw(row[field])
        out.append(entry)
    return out


# A damage skill's row. A circle strikes once, and
# `CommanderSkillData.PreProcess` makes its one sub-effect reach `effectRange`,
# which the row then carries as its count and range; a random circle or a line
# scatters `subEffectCount` sub-effects, `subEffectIntervalTime` apart, each
# striking `subEffectRange` about where it lands; one whose `subEffectBuffID`
# names a buff writes it on what it reaches, which the row then carries.
DAMAGE_INTEGERS = (
    ("effectRangeType", "effect_range_type"),
    ("effectType", "effect_type"),
    ("subEffectDamage", "sub_effect_damage"),
    ("subEffectBuffID", "sub_effect_buff_id"),
)
DAMAGE_FIXED = (
    ("startTime", "start_time"),
    ("effectRange", "effect_range"),
    ("subEffectMoveSpeed", "sub_effect_move_speed"),
    ("subEffectMoveTime", "sub_effect_move_time"),
    ("subEffectDefaultHeight", "sub_effect_default_height"),
    ("subEffectIntervalTime", "sub_effect_interval_time"),
)
DAMAGE_FLAGS = (("isCrossAdvancedShield", "cross_advanced_shield"),)
# PerformNegativeEffect hands IsDirectHit to DamagePerformer; the calculator
# takes ReduceLife instead of OnHitted for a direct hit, bypassing the shield.
HIT_FLAGS = (*DAMAGE_FLAGS, ("isDirectHit", "direct_hit"))


# A terrain skill's row: a line of `subEffectCount` sub-effects, each leaving
# a `RangeItem` of `subEffectRange` where it lands, of the kind its list
# names. `lifeTime` is how long a fire burns, and `effectDuration` the rounds
# the others stand; a fog's `attackRangeChangeRate` is what it does, and an
# acid's or an oil's `buffID` what they write.
TERRAIN_KINDS = (
    ("fireCommanderSkills", "fire"),
    ("oilCommanderSkills", "oil"),
    ("fogCommanderSkills", "fog"),
    ("acidCommanderSkills", "acid"),
)
TERRAIN_INTEGERS = (
    ("effectRangeType", "effect_range_type"),
    ("effectType", "effect_type"),
    ("subEffectCount", "sub_effect_count"),
    ("effectDuration", "effect_duration"),
)
TERRAIN_FIXED = (
    ("startTime", "start_time"),
    ("subEffectRange", "sub_effect_range"),
    ("subEffectMoveSpeed", "sub_effect_move_speed"),
    ("subEffectMoveTime", "sub_effect_move_time"),
    ("subEffectDefaultHeight", "sub_effect_default_height"),
    ("subEffectIntervalTime", "sub_effect_interval_time"),
    ("lifeTime", "life_time"),
    ("fireLifeTime", "fire_life_time"),
    ("attackRangeChangeRate", "attack_range_change_rate"),
)


def terrain_skills_data(group, buffs, standard):
    out = []
    for kind_list, kind in TERRAIN_KINDS:
        for row in group[kind_list]:
            if not kept(row, standard):
                continue
            entry = base_entry(row)
            entry["kind"] = kind
            for field, name in TERRAIN_INTEGERS:
                entry[name] = row.get(field, 0)
            for field, name in TERRAIN_FIXED:
                entry[name] = raw(row.get(field, 0))
            for field, name in DAMAGE_FLAGS:
                entry[name] = bool(row[field])
            buff = row.get("buffID", 0)
            if buff:
                entry["buff"] = buff_data(buffs[buff])
            out.append(entry)
    return out


def ground_fire_data():
    """`Config`'s fire: what a burning terrain deals, and how often."""
    config = build_data.level0("Config")
    return {
        "damage": config["groundFireDamage"],
        "interval": raw(config["fireAttackInterval"]),
    }


def damage_skills_data(group, buffs, standard):
    out = []
    for row in group["damageCommanderSkills"]:
        if not kept(row, standard):
            continue
        circle = row["effectRangeType"] == 0
        entry = base_entry(row)
        for field, name in DAMAGE_INTEGERS:
            entry[name] = row[field]
        entry["sub_effect_count"] = 1 if circle else row["subEffectCount"]
        entry["sub_effect_range"] = raw(row["effectRange"] if circle else row["subEffectRange"])
        for field, name in DAMAGE_FIXED:
            entry[name] = raw(row[field])
        for field, name in HIT_FLAGS:
            entry[name] = bool(row[field])
        if row["subEffectBuffID"]:
            entry["buff"] = buff_data(buffs[row["subEffectBuffID"]])
        out.append(entry)
    return out


# A waypoint skill's row: `CSRC_WayPoint` selects the units within
# `subEffectRange` of the first position and walks them along the path, a
# segment of that width between each two positions. `startTime` and
# `effectRange` are the release's, which the fight does not read. A standard
# beacon walks its own side's units, `effectTargetType` 0, and writes no buff;
# the script refuses a row that does otherwise.
WAYPOINT_FIXED = (("subEffectRange", "sub_effect_range"),)


def waypoint_skills_data(group, standard):
    out = []
    for row in group["wayPointCommanderSkills"]:
        if not kept(row, standard):
            continue
        if row.get("effectTargetType", 0) or row.get("subEffectBuffID", 0):
            raise SystemExit(f"waypoint skill {row['id']} selects target type "
                             f"{row.get('effectTargetType', 0)} and writes buff "
                             f"{row.get('subEffectBuffID', 0)}")
        entry = base_entry(row)
        for field, name in WAYPOINT_FIXED:
            entry[name] = raw(row[field])
        out.append(entry)
    return out


def other_skills_data(group, ids, standard):
    """Every other row, by the list it comes from, which a refusal names."""
    rows = []
    for kind, entries in group.items():
        if not isinstance(entries, list):
            continue
        for row in entries:
            if isinstance(row, dict) and "id" in row and kept(row, standard) and row["id"] not in ids:
                rows.append((row["id"], row, kind))
    return [
        {**base_entry(row), "kind": kind}
        for _, row, kind in sorted(rows, key=lambda item: item[0])
    ]


def render(group):
    standard = standard_commander_skills(build_data.container())
    buffs = {buff["id"]: buff for buff in build_data.container()["buffDatas"]}
    rows = [
        row for row in group["buffCommanderSkills"]
        if kept(row, standard) and carried(buffs[row["subEffectBuffID"]])
    ]
    if not any(row["subEffectBuffID"] == BUFF for row in rows):
        raise SystemExit(f"no buff commander skill writes buff {BUFF}")
    buff_skills = []
    for row in rows:
        entry = base_entry(row)
        for field, name in INTEGERS:
            entry[name] = row.get(field, 0)
        for field, name in FIXED:
            entry[name] = raw(row[field])
        for field, name in DAMAGE_FLAGS:
            entry[name] = bool(row[field])
        entry["buff"] = buff_data(buffs[row["subEffectBuffID"]])
        buff_skills.append(entry)
    support_skills = support_skills_data(group, standard)
    shield_skills = shield_skills_data(group, standard)
    damage_skills = damage_skills_data(group, buffs, standard)
    waypoint_skills = waypoint_skills_data(group, standard)
    terrain_skills = terrain_skills_data(group, buffs, standard)
    written_ids = {
        entry["id"]
        for entries in (buff_skills, support_skills, shield_skills, damage_skills, waypoint_skills, terrain_skills)
        for entry in entries
    }
    return catalog_metadata.dump_staging({
        "schema": "mechcore.commander_skill_effects",
        "buff_skills": buff_skills,
        "support_skills": support_skills,
        "shield_skills": shield_skills,
        "damage_skills": damage_skills,
        "waypoint_skills": waypoint_skills,
        "terrain_skills": terrain_skills,
        "ground_fire": ground_fire_data(),
        "other_skills": other_skills_data(group, written_ids, standard),
    })


def main():
    arguments = build_data.arguments(__doc__, lambda parser: parser.add_argument("--check", action="store_true"))
    written = render(build_data.level0("CommanderSkillGroupData"))
    if arguments.check:
        if not OUTPUT.exists() or OUTPUT.read_text() != written:
            print(f"{OUTPUT} differs from the build's export", file=sys.stderr)
            return 1
        print(f"{OUTPUT} agrees with the build's export byte for byte")
        return 0
    OUTPUT.parent.mkdir(parents=True, exist_ok=True)
    OUTPUT.write_text(written)
    print(f"commander skill effects of build {build_data.build()} -> {OUTPUT}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
