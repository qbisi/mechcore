#!/usr/bin/env python3
"""Extract every unit configuration under `units/` from the build.

    python3 scripts/extract/extract-units.py [--build BUILD] [--check]

A unit's configuration joins four of the build's tables, as
`scripts/build_data.py` reads them:

* `ConfigDataContainer.mechDatas`: life, damage, collision radius, move and
  rotate speed, whether it flies and whether it has a body, `mainSkillID`, and
  for a unit that moves underground the four numbers its move ability reads.
  `isFreeMove` is not read from the table, where it is false for every unit:
  `MechData.PreProcess` sets it on load for the ids in `FREE_MOVE_MASK`.
* `ConfigDataContainer.cardDatas`, the row whose `mechID` is the unit: how many
  members a formation has, their slot size and the formation's footprint.
* `MechSkillGroupData`, the main skill's row, and the list it is in, which is
  the attack's path: `skillDatas` direct, `projectileSkillDatas` projectile,
  `laserSkillDatas` laser, `controllBeamSkillDatas` control beam.
* The unit's prefab, `MechData.prefabName` in `sharedassets0`, whose
  `RVOControllerFixed` sizes its avoidance: `Mech_Default_<id>` for every unit
  but the Mountain, whose is `Mech_Default_51`.

`catalog_metadata.py` selects deployable and spawned units. Their file names
must match the snake case of each unit's official English name. The staged
`unit_techs.json` supplies the technologies each unit can research. The script
lists standard units missing from the catalog for review. A main skill the
simulator's shape cannot state (a loading skill, an initial cooldown, an
unknown kind of path) stops the script for that unit.

    python3 scripts/extract/extract-units.py [--build BUILD] [--check]
"""

import pathlib
import struct
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import build_data  # noqa: E402
from build_data import ONE, raw  # noqa: E402
import catalog_metadata  # noqa: E402

OUT = catalog_metadata.extract_dir()
UNITS = OUT / "units"
UNIT_TECHS = OUT / "unit_techs.json"
SIZES = {0: "xs", 1: "s", 2: "m", 3: "l", 4: "xl", 5: "xxl"}
# `MechData.PreProcess` sets `isFreeMove` for an id of at most 54 whose bit is
# set in the literal 0x40000000040010: the Melting Point, the Wraith and the
# id 54 unit. The table's own column is false for every unit.
FREE_MOVE_MASK = 0x40000000040010

# `MechData.mechType`, a `UnitType`: what `UnitUtility.IsEffectTarget` reads
# for a row targeting small, medium or huge units.
UNIT_SIZES = {0: "small", 1: "medium", 2: "huge"}

# The lists of `TechnologyGroupData` whose rows make a unit of `unitID`.
SUMMONING_TECHNOLOGIES = ("supportUnitTechnologies", "deadSummonTechnologies", "moveAbilitySummonTechDatas")


def free_move(unit):
    return unit <= 54 and bool(FREE_MOVE_MASK >> unit & 1)


# `MechMoveType`: `MoveAbility.Create` makes an `UndergroundMoveAbility` for
# `Underground` and a `CloakMoveAbility` for `Cloak`, which no unit's row sets.
MOVE_NORMAL, MOVE_UNDERGROUND = 0, 1


# `FightWeapon`'s constructor gives each weapon of the unit whose data is 27,
# the Raiden, a transform of its own of `RotateType.Fixed`, parented to the
# unit's own. No table column says so.
FIXED_TO_BODY_UNIT = 27
WEAPON_MODES = {0: "normal", 1: "group", 2: "standalone", 3: "side_arm"}
# `WeaponMode.SideArm`: an extra skill that fires in turn with its unit's main
# one, at what stands about the main skill's lock (`FightSkill.IsSideArmSkill`).
SIDE_ARM = 3
# `EDamageType.Fire`.
DAMAGE_FIRE = 1
# `WeaponMountNode`, which the skill's `weaponMountNode` names: what a weapon
# that turns within an arc turns about. `Default` is written as nothing.
WEAPON_MOUNTS = {1: "mech", 2: "mech_body"}


def grid(value, scale):
    """An FPoint on a 1/scale grid, as an int when whole or short float otherwise."""
    number = round(raw(value) * scale / ONE) / scale
    return int(number) if number == int(number) else number


def ratio(value):
    number = float(f"{raw(value) / ONE:.11f}")
    return int(number) if number == int(number) else number


def readable(value):
    """The shortest number whose Q32.32 truncation is the raw value."""
    for digits in range(10):
        text = f"{round(raw(value) / ONE, digits):.{digits}f}"
        if int(float(text) * ONE) == raw(value):
            return int(text) if digits == 0 else float(text)
    raise SystemExit(f"no decimal reads back as {raw(value)}")


def single(value):
    text = f"{value:.8g}"
    if struct.pack("<f", float(text)) != struct.pack("<f", value):
        raise SystemExit(f"{value} does not round-trip as a single")
    number = float(text)
    return int(text) if number == int(number) and "." not in text and "e" not in text.lower() else number


def skill_rows():
    rows = {}
    for kind, table in build_data.level0("MechSkillGroupData").items():
        if isinstance(table, list):
            for row in table:
                rows[row["id"]] = (kind, row)
    return rows


def refuse(unit, reason):
    raise SystemExit(f"unit {unit}: {reason}")


def render(mech, card, kind, skill, rvo, type_name, extra_weapons, summoned):
    unit = mech["id"]
    # A special or test unit is written only where a technology makes it: the
    # Spider Mine a Tarantula's Spider Mine makes, the Larva a Sandworm's
    # Replicate makes.
    if (card["specialUnit"] > 0 or card["isTestUnit"]) and not summoned:
        refuse(unit, "is a special or test unit")
    if raw(skill["damageRate"]) != ONE or skill["damage"]:
        refuse(unit, "main skill carries its own damage")
    for field in ("initialCoolDownTime",):
        if raw(skill[field]):
            refuse(unit, f"main skill has {field}")
    for field in ("isLoadingType", "isDiffusion", "useSelfSplash"):
        if skill[field]:
            refuse(unit, f"main skill sets {field}")
    if skill["weaponMode"] not in WEAPON_MODES or skill["weaponMode"] == SIDE_ARM:
        refuse(unit, f"main skill has weapon mode {skill['weaponMode']}")
    if mech["moveType"] not in (MOVE_NORMAL, MOVE_UNDERGROUND):
        refuse(unit, "moves cloaked")
    unit_doc = {
        "schema": "mechcore.unit",
        "type_name": type_name,
        "unit_type_id": unit,
        "main_skill": skill["id"],
        "formation": {
            "members": card["mechCount"],
            "slot_size": card["slotSize"],
            "footprint": {
                "width": grid(card["cardBaseSize"]["x"], 1000),
                "depth": grid(card["cardBaseSize"]["y"], 1000),
            },
        },
        "domain": "air" if mech["isFly"] else "ground",
        "size": UNIT_SIZES[mech["mechType"]],
        "max_life": mech["life"],
        "collision_radius": grid(mech["radius"], 1000),
        "move_speed": mech["moveSpeed"],
        "rotate_speed": grid(mech["rotateSpeed"], 1000),
        "has_body": bool(mech["isHaveBody"]),
    }
    if free_move(unit):
        unit_doc["free_move"] = True
    if mech["isHaveBody"]:
        unit_doc["independent_aim"] = False
    if mech["isEnableMechSearchTarget"]:
        unit_doc["mech_search"] = True
    unit_doc["rvo"] = {
        "outer_radius": grid(rvo["radiusOuter"], 1000),
        "inner_radius": grid(rvo["radiusInner"], 1000),
        "size": SIZES[rvo["size"]],
        "collider_priority": rvo["colliderPriority"],
        "priority": readable(rvo["priority"]),
    }
    if mech["moveType"] == MOVE_UNDERGROUND:
        unit_doc["underground"] = {
            "enter": grid(mech["moveAbilityEnterTime"], 2000),
            "exit": grid(mech["moveAbilityExitTime"], 2000),
            "exit_keep": grid(mech["moveAbilityExitKeepEffectTime"], 2000),
            "attack_range": grid(mech["underGroundExitRange"], 1000),
        }
    unit_doc["attack"] = attack_data(unit, kind, skill, mech["damage"], mech["attackAngle"])
    if kind == "explosionSkillDatas":
        unit_doc["explosion"] = main_explosion_data(unit, skill)
    extras = []
    for technology, (extra_kind, extra_skill, row) in extra_weapons.items():
        written = extra_weapon_data(mech, technology, extra_kind, extra_skill, row)
        if written is not None:
            extras.append(written)
    if extras:
        unit_doc["extra_weapons"] = extras
    return catalog_metadata.dump_staging(unit_doc)


# `ExplosiveDamageCondition`: what an explosion deals, the skill's attack
# damage or the life its unit had before it took its own.
EXPLOSION_DAMAGE = {0: "attack", 2: "current_life"}
# `SupportUnitPositionSpace` and `DynamicMechLevel` names.
POSITION_SPACES = {1: "parent", 2: "parent_body"}
PARENT_LEVEL = 3
# `SupportUnitAppearType`: an appear type whose make waits out the row's
# `productTime` (`SupportUnitCreator.CreateMech`), and the one the simulator
# reads, `ShellWithAnimator`.
APPEAR_PRODUCT_TIME = 8


def main_explosion_data(unit, skill):
    """A main skill that is an explosion: the unit's blow is its own death
    (`SuicideEffect`), and its death strikes everything within the skill's
    splash (`DeadExplosiveController`)."""
    if (skill["isPreemptive"] or skill["hasDeadRangeItem"]
            or skill["explosiveDamageCondition"] not in EXPLOSION_DAMAGE):
        refuse(unit, "main skill is an explosion this shape cannot state")
    return {
        "damage": EXPLOSION_DAMAGE[skill["explosiveDamageCondition"]],
        "damage_multiplier": readable(skill["damageMultiplier"]),
        "friendly_fire": bool(skill["enableFriendlyFire"]),
    }


def support_data(mech, technology, skill, row):
    """A technology's support skill, a preemptive skill beside the main one
    (`FightSupportSkill`) whose production line (`SupportUnitCreator`) makes
    a unit at its own level each time a batch is due and the skill may start:
    how many at once and how often, how long each takes to appear, and where
    about its unit. A row the simulator's shape cannot state is left out, and
    the simulator refuses the technology by name."""
    if (skill["appearType"] != APPEAR_PRODUCT_TIME or skill["unitLevel"] != PARENT_LEVEL
            or skill["positionSpace"] not in POSITION_SPACES or not skill["positions"]
            or not skill["isPreemptive"] or skill["isPreemptivePermanent"]
            or row.get("buffID") or row.get("rangeItemType", -1) != -1):
        return None
    try:
        attack = attack_data(mech["id"], "supportSkillDatas", skill, 0,
                             skill["canAttackAngle"], angle_absent=360 * ONE)
    except SystemExit:
        return None
    return {
        "technology": technology,
        "skill": skill["id"],
        "use_main_skill_range": bool(row.get("useMainSkillRange", False)),
        "damage_by_level": [],
        "production": {
            "unit_type_id": skill["unitID"],
            "level": "parent",
            "max_batch": skill["maxBatch"],
            "max_alive": skill["maxCount"],
            "per_time": skill["createCountPerTime"],
            "interval": grid(skill["createDuration"], 2000),
            "appear": grid(skill["productTime"], 2000),
            "frame": POSITION_SPACES[skill["positionSpace"]],
            "offsets": [
                {"x": grid(position["x"], 1000), "y": grid(position["y"], 1000)}
                for position in skill["positions"]
            ],
        },
        "attack": attack,
    }


def rocket_punch_data(mech, technology, skill, row):
    """A technology's rocket punch (`FightRocketPunchSkill`): a preemptive
    projectile skill that starts only while its unit's life, over its
    maximum, is at or below the condition for the punch it is at, the first
    or the second (`RocketPunchAttackChecker`), at most `triggerCount` times
    a fight. A row the simulator's shape cannot state is left out, and the
    simulator refuses the technology by name."""
    if (not skill["isPreemptive"] or skill["isPreemptivePermanent"] or raw(skill["damageRate"])
            or row.get("buffID") or row.get("rangeItemType", -1) != -1 or skill["triggerCount"] != 2
            or raw(skill["initialCoolDownTime"]) or skill["isLoadingType"] or skill["useSelfSplash"]):
        return None
    try:
        attack = attack_data(mech["id"], "projectileSkillDatas", skill,
                             (skill["damage"] or [0])[0],
                             skill["canAttackAngle"], angle_absent=360 * ONE)
    except SystemExit:
        return None
    return {
        "technology": technology,
        "skill": skill["id"],
        "use_main_skill_range": bool(row.get("useMainSkillRange", False)),
        "damage_by_level": list(skill["damage"]),
        "rocket_punch": {
            "life_conditions": [readable(skill[f"lifePercentCondition{index}"]) for index in range(2)],
            "trigger_count": skill["triggerCount"],
        },
        "attack": attack,
    }


def extra_weapon_data(mech, technology, kind, skill, row):
    """An extra weapon technology's skill, when the simulator's shape can state it."""
    if "meleeSkillID" in row:
        return melee_data(mech, technology, kind, skill)
    if kind == "explosionSkillDatas":
        return explosion_data(mech, technology, skill, row)
    if kind == "supportSkillDatas":
        return support_data(mech, technology, skill, row)
    if kind == "rocketPunchSkillDatas":
        return rocket_punch_data(mech, technology, skill, row)
    item = row.get("rangeItemType", -1)
    fire, oil, fog = item == 0, item == 1, item == 2
    buff = buff_row(row["buffID"]) if row.get("buffID") else None
    if (item not in (-1, 0, 1, 2) or (row.get("buffID") and buff is None) or (oil and buff is None)
            or (not fire and not oil and any(raw(value) for value in row.get("fireLifeTime") or []))
            or (not fog and raw(row.get("fogAttackRangeChangeRate")))
            or (fog and not (
                (row.get("buffID") and buff is not None and not raw(row.get("fogAttackRangeChangeRate")))
                or (not row.get("buffID") and raw(row.get("fogAttackRangeChangeRate")))
            ))):
        return None
    if raw(skill["damageRate"]) and (
            skill["damage"] or kind not in ("aroundSkillData", "controllBeamSkillDatas", "laserSkillDatas",
                                            "projectileSkillDatas", "skillDatas")):
        return None
    if raw(skill["initialCoolDownTime"]) or (skill["isLoadingType"] and raw(skill["reloadingTime"])) or (
            skill["isDiffusion"] and kind != "skillDatas"):
        return None
    if kind == "aroundSkillData" and (
            not skill["isPreemptive"] or skill["isPreemptivePermanent"] or raw(skill["preemptiveInterval"])):
        return None
    if kind != "aroundSkillData" and (
            skill["isPreemptive"] or (skill["useSelfSplash"] and kind != "skillDatas")):
        return None
    try:
        attack = attack_data(mech["id"], kind, skill, (skill["damage"] or [0])[0],
                             skill["canAttackAngle"], angle_absent=360 * ONE)
    except SystemExit:
        return None
    entry = {
        "technology": technology,
        "skill": skill["id"],
        "use_main_skill_range": bool(row.get("useMainSkillRange", False)),
        "damage_by_level": list(skill["damage"]),
    }
    if raw(skill["damageRate"]):
        entry["damage_rate"] = readable(skill["damageRate"])
    if skill["ignoreEquipmentEffect"]:
        entry["ignore_equipment"] = True
    if skill["isLoadingType"]:
        entry["loading_type"] = True
    if row.get("energyShieldDamage", -1) >= 0:
        entry["shield_damage"] = row["energyShieldDamage"]
    life = [grid(value, 2000) for value in row.get("fireLifeTime") or []]
    if fire:
        entry["fire"] = {"life_time": life}
    if oil:
        entry["oil"] = {"fire_life_time": life}
    if fog:
        if raw(row.get("fogAttackRangeChangeRate")):
            entry["fog"] = {"attack_range_rate": readable(row["fogAttackRangeChangeRate"])}
        else:
            entry["fog"] = {}
    if buff:
        entry["buff"] = buff_data(buff)
    entry["attack"] = attack
    return entry


# The `buffDatas` fields a technology's skill's buff may set, as the
# simulator reads them; a buff that sets any other is left out.
BUFF_READ = {
    "buffDivide": "divide", "isAdditiveMode": "additive", "debuff": "debuff",
    "invincible": "invincible", "speedChangeValue": "move_speed_value",
    "speedChangeRate": "move_speed_rate", "amplifyDamageRate": "amplify_damage_rate",
    "attackRangeChangeValue": "attack_range_value",
    "currentLifeDisposableChangeRate": "current_life_rate",
    "disableTechnology": "disable_technology",
}
BUFF_OPTIONAL_READ = {
    "attackRangeChangeRate": "attack_range_rate",
    "extraAttackRangeChangeRate": "extra_attack_range_rate",
}
BUFF_DESCRIPTIVE = {"id", "name", "isTestData", "duration", "stepTime", "effectType",
                    "isClearSelfBuffWhenDisableTech"}


def turn_kept_buffs():
    """The buffs a unit a control beam turns keeps, `TeamTranslationSystem.ignoredBuffs`:
    `Config.GetTeamTranslationIgnoredBuffs` reads the `BuffGroup` that the common
    parameter `hacker_cannot_clear_bufflist` names, and `BuffManager.RemoveBuffEffect`
    removes every other as the unit turns."""
    structure = build_data.container()
    group = int(next(row["value"] for row in structure["commonParms"]
                     if row["key"] == "hacker_cannot_clear_bufflist"))
    return next(row["buffs"] for row in structure["buffGroups"] if row["id"] == group)


def buff_row(identifier):
    """The `buffDatas` row a technology's skill writes, when the simulator
    reads every field it sets."""
    buff = {buff["id"]: buff for buff in build_data.container()["buffDatas"]}[identifier]
    if any(raw(value) not in (0, False, None, "", [], {}) for field, value in buff.items()
           if field not in BUFF_READ and field not in BUFF_OPTIONAL_READ and field not in BUFF_DESCRIPTIVE):
        return None
    return buff


def buff_data(buff):
    """A buff as `units/*.json` states it."""
    entry = {
        "id": buff["id"],
        "duration": readable(buff["duration"]),
        "step_time": readable(buff["stepTime"]),
    }
    for field, name in BUFF_READ.items():
        value = raw(buff[field])
        entry[name] = bool(value) if isinstance(value, bool) else value
    for field, name in BUFF_OPTIONAL_READ.items():
        value = raw(buff.get(field, 0))
        if value:
            entry[name] = value
    return entry


def melee_data(mech, technology, kind, skill):
    """The melee skill a melee-mode technology adds as its unit's permanent
    preemptive skill (`MeleeModeEffectSystem.AddMeleeSkill`), when the
    simulator's shape can state it."""
    if (kind != "skillDatas" or not skill["isPreemptive"] or not skill["isPreemptivePermanent"]
            or skill["permanentPreemptiveActiveConditionType"] != 2
            or skill["permanentPreemptiveActiveBuffID"]
            or skill["permanentPreemptiveExtraWeaponActiveBuffID"]
            or skill["damage"] or raw(skill["initialCoolDownTime"])
            or any(skill[field] for field in ("isLoadingType", "isDiffusion", "useSelfSplash"))):
        return None
    try:
        attack = attack_data(mech["id"], kind, skill, 0,
                             skill["canAttackAngle"], angle_absent=360 * ONE)
    except SystemExit:
        return None
    return {
        "technology": technology,
        "skill": skill["id"],
        "use_main_skill_range": False,
        "damage_by_level": [],
        "damage_rate": readable(skill["damageRate"]),
        "preemptive": {
            "ammo_empty": {
                "transition": readable(skill["permanentPreemptiveActiveConditionParamFloat"]),
                "incompatible": list(skill["permanentPreemptiveIncompatibleSkillID"]),
            },
        },
        "attack": attack,
    }


def explosion_data(mech, technology, skill, row):
    """An explosion skill an extra weapon technology adds as its unit's
    permanent preemptive skill, when the simulator's shape can state it."""
    if (row.get("rangeItemType", -1) != -1 or row.get("buffID")
            or row.get("energyShieldDamage", -1) != -1
            or any(raw(value) for value in row.get("fireLifeTime") or [])
            or raw(row.get("fogAttackRangeChangeRate")) or raw(row.get("allWeaponReduceDamageRate"))):
        return None
    if (not skill["isPreemptive"] or not skill["isPreemptivePermanent"]
            or skill["permanentPreemptiveActiveConditionType"] != 1
            or skill["permanentPreemptiveExtraWeaponActiveBuffID"]
            or skill["permanentPreemptiveIncompatibleSkillID"]
            or len(skill["permanentPreemptiveActiveBuffID"]) != 1
            or skill["explosiveDamageCondition"] != 2
            or (skill["hasDeadRangeItem"] and skill["deadRangeItemType"] != 0)
            or skill["damage"] or raw(skill["initialCoolDownTime"])
            or any(skill[field] for field in ("isLoadingType", "isDiffusion", "useSelfSplash"))):
        return None
    buff = buff_row(skill["permanentPreemptiveActiveBuffID"][0])
    if buff is None:
        return None
    try:
        attack = attack_data(mech["id"], "explosionSkillDatas", skill, 0,
                             skill["canAttackAngle"], angle_absent=360 * ONE)
    except SystemExit:
        return None
    entry = {
        "technology": technology,
        "skill": skill["id"],
        "use_main_skill_range": bool(row.get("useMainSkillRange", False)),
        "damage_by_level": [],
    }
    if raw(skill["damageRate"]):
        entry["damage_rate"] = readable(skill["damageRate"])
    entry["preemptive"] = {
        "life_below": readable(skill["permanentPreemptiveActiveConditionParamFloat"]),
        "buff": buff_data(buff),
    }
    explosion = {
        "damage": EXPLOSION_DAMAGE[skill["explosiveDamageCondition"]],
        "damage_multiplier": readable(skill["damageMultiplier"]),
        "friendly_fire": bool(skill["enableFriendlyFire"]),
    }
    if skill["hasDeadRangeItem"]:
        explosion["dead_fire"] = {
            "life_time": readable(skill["deadRangeItemLifeTime"]),
            "radius": grid(skill["deadRangeItemRange"], 1000),
        }
    entry["explosion"] = explosion
    entry["attack"] = attack
    return entry


def attack_data(unit, kind, skill, base_damage, attack_angle, angle_absent=None):
    """A skill's attack, as `units/*.json` states it."""
    if angle_absent is not None and raw(attack_angle) <= 0:
        attack_angle = {"m_rawValue": angle_absent}
    out = {
        "base_damage": base_damage,
        "min_range": grid(skill["minAttackRange"], 1000),
        "range": grid(skill["attackRange"], 1000),
        "attack_half_angle": grid(attack_angle, 1000),
        "targets": {"ground": bool(skill["canAttackGround"]), "air": bool(skill["canAttackAir"])},
        "lock_target": bool(skill["isLockTarget"]),
        "quick_switch_target": bool(skill["enableQuickSwitchTarget"]),
        "timing": {
            "interval": grid(skill["attackDuration"], 2000),
            "interval_offset": grid(skill["attackDurationRandomValue"], 2000),
            "initial_cooldown": 0,
            "prepare": grid(skill["prepareTime"], 2000),
            "attack_point": grid(skill["attackPoint"], 2000),
            "backswing": grid(skill["attackBackswing"], 2000),
            "cooling": grid(skill["coolingTime"], 2000),
        },
        "splash_radius": grid(skill["splashRange"], 1000),
    }
    if kind == "projectileSkillDatas":
        strength = skill["attackStrength"]
        if strength <= 0:
            strength = next(row["attackStrength"] for row in build_data.container()["mechDatas"] if row["id"] == unit)
        out["projectile_strength"] = strength
    if skill.get("damageType", 0) == DAMAGE_FIRE:
        out["fire_damage"] = True
    weapons = {
        "mode": WEAPON_MODES[skill["weaponMode"]],
        "indices": [weapon["index"] for weapon in skill["weapons"]],
        "per_skill": skill["weaponCountPerSkill"],
    }
    if skill["weaponMode"] == 1:
        weapons["fusillade"] = bool(skill["isFusillade"])
        weapons["allow_same_target"] = bool(skill["canAttackSameTarget"])
    if raw(skill["extraWeaponRotateSpeed"]):
        weapons["rotation_speed"] = grid(skill["extraWeaponRotateSpeed"], 1000)
    if unit == FIXED_TO_BODY_UNIT:
        weapons["fixed_to_body"] = True
    fixed = [(weapon["defaultAngle"], weapon["rotateAngleLeft"], weapon["rotateAngleRight"]) == (0, 0, 0)
             for weapon in skill["weapons"]]
    if any(fixed) and not all(fixed):
        refuse(unit, "fixes some weapons straight ahead and not others")
    if skill["weaponMountNode"]:
        weapons["mount"] = WEAPON_MOUNTS[skill["weaponMountNode"]]
    if (not all(fixed) or skill["weaponMode"] == 2) and any(
            (weapon["defaultAngle"], weapon["rotateAngleLeft"], weapon["rotateAngleRight"]) != (0, -1, -1)
            for weapon in skill["weapons"]):
        arcs = []
        for weapon in skill["weapons"]:
            arc = {"default": weapon["defaultAngle"]}
            for side, field in (("left", "rotateAngleLeft"), ("right", "rotateAngleRight")):
                if weapon[field] >= 0:
                    arc[side] = weapon[field]
            arcs.append(arc)
        weapons["arcs"] = arcs
    out["weapons"] = weapons
    out["melee"] = bool(skill["isMeleeAttack"])
    out["crosses_shields"] = bool(skill["canCrossAdvancedShield"])
    if raw(skill["extraShieldAttackRange"]):
        out["extra_shield_range"] = grid(skill["extraShieldAttackRange"], 1000)
    if skill["useDefaultRotationSearchTarget"]:
        out["default_rotation_search"] = True
    if skill.get("useSelfSplash"):
        out["self_splash"] = True
    if skill["isDiffusion"]:
        out["diffusion"] = {
            "interval": readable(skill["diffusionInteval"]),
            "speed": readable(skill["diffusionSpeed"]),
        }
    if skill["weaponMode"] == SIDE_ARM:
        out["side_arm"] = {
            "search_range": grid(skill["sideArmSearchRange"], 1000),
            "fire_delay": grid(skill["sideArmFireDelay"], 2000),
        }
    if kind == "projectileSkillDatas":
        life = skill["maxLife"] or [0]
        out["path"] = {
            "type": "projectile",
            "count": skill["projectileCount"],
            "release_interval": grid(skill["projectileDuration"], 2000),
            "speed": grid(skill["bulletSpeed"], 1000),
            "target_offset_radius": grid(skill["randomTargetRange"], 1000),
            "evenly_allocate_targets": bool(skill["isEvenlyAllocated"]),
            "extra_search_range": grid(skill["extraSearchRange"], 1000),
            "pre_flight_height": grid(skill["preFlyHeight"], 1000),
            "simulated_motion": bool(skill["isSimulateMode"]),
            "interceptible": bool(skill["canBeIntercept"]),
            "max_life": life[0],
        }
    elif kind == "skillDatas":
        out["path"] = {"type": "direct"}
    elif kind == "explosionSkillDatas":
        out["path"] = {"type": "suicide"}
    elif kind == "supportSkillDatas":
        out["path"] = {"type": "support"}
    elif kind == "aroundSkillData":
        out["path"] = {
            "type": "around",
            "select_radius": grid(skill["radiusForSelectTarget"], 1000),
            "target_count": skill["targetNumCondition"],
        }
    elif kind == "laserSkillDatas":
        out["path"] = {
            "type": "laser",
            "damage_multipliers": [ratio(value) for value in skill["damageMultiplier"]],
        }
    elif kind == "controllBeamSkillDatas":
        out["path"] = {
            "type": "control_beam",
            "warmup_attack_count": skill["prepareAttackCount"],
            "warmup_damage_multiplier": single(skill["prepareAttackDamageMultiplier"]),
            "keeps_buffs": list(turn_kept_buffs()),
        }
    elif kind == "sweepSkillDatas":
        if len(skill["unitRadiusList"]) != len(skill["maxDamageTimesList"]):
            refuse(unit, "sweep lists a hit cap for other than each unit radius")
        out["path"] = {
            "type": "sweep",
            "perpendicular": bool(skill["isPerpendicular"]),
            "length": skill["sweepLength"],
            "width": skill["sweepWidth"],
            "sweeps": skill["sweepTimes"],
            "damage_times": skill["damageTimes"],
            "damage_interval": readable(skill["damageInteval"]),
            "damage_delay": readable(skill["damageDelay"]),
            "hit_caps": [
                {"radius": readable(radius), "hits": hits}
                for radius, hits in zip(skill["unitRadiusList"], skill["maxDamageTimesList"])
            ],
        }
    else:
        refuse(unit, f"main skill is a {kind} row")
    return out


def main():
    arguments = build_data.arguments(__doc__, lambda parser: parser.add_argument("--check", action="store_true"))
    structure = build_data.container()
    mechs = {row["id"]: row for row in structure["mechDatas"]}
    cards = {row["mechID"]: row for row in structure["cardDatas"]}
    skills = skill_rows()
    names = build_data.names("MechData")
    extra_rows = {row["id"]: row for row in build_data.level0("TechnologyGroupData")["extraWeaponTechnologies"]
                  if not row.get("isTestData") and build_data.in_standard(row)}
    melee_rows = {row["id"]: row for row in build_data.level0("TechnologyGroupData")["meleeModeTechData"]
                  if not row.get("isTestData") and build_data.in_standard(row)}
    researched = {}
    for entry in catalog_metadata.load_staging(UNIT_TECHS)["units"]:
        researched[entry["unit_id"]] = [tech["id"] for tech in entry["technologies"]]
    rvos = build_data.shared("RVOControllerFixed")
    # The units a researched technology's support skill makes, and those a
    # researched technology makes itself: its production line's
    # (`supportUnitTechnologies`), where its unit dies (`deadSummonTechnologies`)
    # or as its unit moves (`moveAbilitySummonTechDatas`).
    summoned = {
        skills[row["skillID"]][1]["unitID"]
        for technologies in researched.values() for technology in technologies
        if (row := extra_rows.get(technology)) and skills[row["skillID"]][0] == "supportSkillDatas"
    }
    groups = build_data.level0("TechnologyGroupData")
    every_researched = {technology for technologies in researched.values() for technology in technologies}
    summoned |= {
        row["unitID"]
        for kind in SUMMONING_TECHNOLOGIES for row in groups.get(kind, [])
        if row["id"] in every_researched
    }

    UNITS.mkdir(parents=True, exist_ok=True)
    files = {
        uid: UNITS / f"{name}.json"
        for uid, (name, _) in catalog_metadata.UNIT_SPECS.items()
    }
    for uid, name in catalog_metadata.SPAWNED_UNIT_NAMES.items():
        files[uid] = UNITS / f"{name}.json"
    written, differing = 0, []
    for unit, path in sorted(files.items()):
        type_name = build_data.snake(names[unit]["en"])
        if path.stem != type_name:
            raise SystemExit(f"{path.name} holds unit {unit}, whose English name is {names[unit]['en']!r}")
        kind, skill = skills[mechs[unit]["mainSkillID"]]
        extra_weapons = {
            technology: (*skills[extra_rows[technology]["skillID"]], extra_rows[technology])
            for technology in researched.get(unit, []) if technology in extra_rows
        }
        # A melee-mode technology's melee skill, after the extra weapons.
        extra_weapons |= {
            technology: (*skills[melee_rows[technology]["meleeSkillID"]], melee_rows[technology])
            for technology in researched.get(unit, []) if technology in melee_rows
        }
        text = render(mechs[unit], cards[unit], kind, skill, rvos[mechs[unit]["prefabName"]], type_name,
                      extra_weapons, unit in summoned)
        if arguments.check:
            if not path.exists() or path.read_text(encoding="utf-8") != text:
                differing.append(path.name)
        else:
            path.write_text(text, encoding="utf-8")
            written += 1
    unconfigured = [
        f"{unit} {names.get(unit, {}).get('en', '?')}"
        for unit, card in sorted(cards.items())
        if unit not in files and build_data.in_standard(card) and not card["isTestUnit"]
        and card["specialUnit"] <= 0 and unit in mechs and unit < 1000
    ]
    if unconfigured:
        print(f"units the build fields missing from {UNITS}: {', '.join(unconfigured)}")
    if arguments.check:
        if differing:
            print(f"differ from build {build_data.build()}: {', '.join(differing)}", file=sys.stderr)
            return 1
        print(f"{len(files)} unit configurations agree with build {build_data.build()}")
        return 0
    print(f"{written} unit configurations from build {build_data.build()} -> {UNITS}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
