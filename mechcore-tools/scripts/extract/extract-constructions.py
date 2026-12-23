#!/usr/bin/env python3
"""Extract what a construction is (`constructions.json`).

A construction is not one object. `GroupConstructionManager.CreateConstruction`
builds a `FightConstruction` per child and hands them back as a list, so the
numbers a fight reads are per child — a Defensive Wall's `maxLife` is one
block's, not the wall's. `docs/rules/constructions.md` says what each field
means and which of them this build has measured.

The source is `ConfigDataContainer.constructionDatas`, as `scripts/build_data.py`
reads the build's typed export, so nothing here depends on declaration order.

Two checks stand between the export and the table.

* Every construction the layout catalog names must have a grid whose cells are
  ten metres: `gridColumnCount x 10` by `gridRowCount x 10` has to equal the
  footprint `scripts/extract/catalog_metadata.py` pins, and that footprint was read
  off placements the game accepted rather than out of this object.
* Every row must carry a positive `count` and `maxLife`, because both are per
  child and a zero would mean the fields are not the ones they are named.

A construction a layout can place that deals damage fires a skill, and its
`ProjectileSkillData` row, from `MechSkillGroupData` as `scripts/extract/extract-skills.py`
reads it, is written under `skills` in the shape a unit's `attack` has; the
construction's own `damage` and `attackAngle` are written as its `base_damage`
and `attack_half_angle`, which the loader checks back.

    python3 scripts/extract/extract-constructions.py [--build BUILD]
"""

import importlib.util
import pathlib
import re
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import build_data  # noqa: E402
from build_data import ONE  # noqa: E402
import catalog_metadata  # noqa: E402

ROOT = pathlib.Path(__file__).resolve().parents[3]
OUTPUT = catalog_metadata.extract_dir() / "constructions.json"
# The side of one deployment grid cell, in metres. `layout.md` states it as the
# grid a placement is checked against, and it is what turns a row's grid counts
# into the footprint the catalog carries.
CELL = 10

# The fields carried through, in the order they are written. What is left out
# is the client's: icon, portrait, wireframe, prefab, description and story.
INTEGERS = (
    "count",
    "maxLife",
    "damage",
    "durability",
    "blockWidth",
    "space",
    "gridColumnCount",
    "gridRowCount",
    "realRowCount",
    "rotateSpeed",
    "skillID",
    "exp",
    "sellSupply",
    "pathfindingColliderPriority",
    "defaultActorVisibility",
)
FIXED = ("radius", "pathRadius", "attackAngle", "specialDamageReduceRate")
FLAGS = (
    "hasDurability",
    "canBeBought",
    "canBeSold",
    "canBeEffectedByTowerBuff",
    "enableSearchTarget",
    "quickSearchTarget",
)
SNAKE = re.compile(r"(?<!^)(?=[A-Z])")


def snake(name):
    return SNAKE.sub("_", name).lower().replace("i_d", "id")


def catalog_footprints():
    """What the layout catalog names a construction, and the box it reserves."""
    return {
        cid: (name, width, height)
        for cid, (name, (width, height), _) in catalog_metadata.CONSTRUCTION_SPECS.items()
    }


def rows():
    return build_data.container()["constructionDatas"]


def skill_reader():
    """`extract-skills.py`, whose file name is not a module name."""
    spec = importlib.util.spec_from_file_location(
        "extract_skills", pathlib.Path(__file__).with_name("extract-skills.py")
    )
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def skill_rows(entries):
    """The skill each placeable construction that deals damage fires."""
    firing = [body for body in entries if "layout_name" in body and body["damage"] != 0]
    if not firing:
        return []
    reader = skill_reader()
    every = {row["id"]: row for row in reader.rows()}
    skills = {}
    for body in firing:
        row = every.get(body["skill_id"])
        if row is None or row["kind"] != "projectileSkillDatas":
            raise SystemExit(
                f"construction {body['id']} ({body['layout_name']}) fires skill "
                f"{body['skill_id']}, which is not a ProjectileSkillData row"
            )
        skills[row["id"]] = attack(row, body)
    return [skills[id_] for id_ in sorted(skills)]


# `GameRiver.Fight.WeaponMode`.
WEAPON_MODES = {0: "normal", 1: "group", 2: "standalone"}


def number(value):
    """An FPoint as the decimal it was authored as: 0.2999999998 is 0.3."""
    rounded = round(value, 6)
    return int(rounded) if rounded == int(rounded) else rounded


def attack(row, body):
    # ConstructionData..ctor initializes its nonserialized attackStrenth to 3;
    # PreProcess leaves it unchanged. A positive skill override takes priority.
    return {
        "id": row["id"],
        "name": row.get("name"),
        "attack": {
            "base_damage": body["damage"],
            "projectile_strength": row["attackStrength"] if row["attackStrength"] > 0 else 3,
            "min_range": number(row["minAttackRange"]),
            "range": number(row["attackRange"]),
            "attack_half_angle": number(body["attack_angle"] / ONE),
            "targets": {"ground": row["canAttackGround"], "air": row["canAttackAir"]},
            "lock_target": row["isLockTarget"],
            "quick_switch_target": row["enableQuickSwitchTarget"],
            "timing": {
                "interval": number(row["attackDuration"]),
                "interval_offset": number(row["attackDurationRandomValue"]),
                "initial_cooldown": number(row["initialCoolDownTime"]),
                "prepare": number(row["prepareTime"]),
                "attack_point": number(row["attackPoint"]),
                "backswing": number(row["attackBackswing"]),
                "cooling": number(row["coolingTime"]),
            },
            "splash_radius": number(row["splashRange"]),
            "weapons": {
                "mode": WEAPON_MODES[row["weaponMode"]],
                "indices": [weapon["index"] for weapon in row["weapons"]],
                "per_skill": row["weaponCountPerSkill"],
            },
            "melee": row["isMeleeAttack"],
            "crosses_shields": row["canCrossAdvancedShield"],
            "path": {
                "type": "projectile",
                "count": row["projectileCount"],
                "release_interval": number(row["projectileDuration"]),
                "speed": number(row["bulletSpeed"]),
                "target_offset_radius": number(row["randomTargetRange"]),
                "evenly_allocate_targets": row["isEvenlyAllocated"],
                "extra_search_range": number(row["extraSearchRange"]),
                "pre_flight_height": number(row["preFlyHeight"]),
                "simulated_motion": row["isSimulateMode"],
                "interceptible": row["canBeIntercept"],
                "max_life": (row["maxLife"] or [0])[0],
            },
            **(
                {"magazine": {"capacity": row["loadingCapacity"], "reload": number(row["reloadingTime"])}}
                if row["isLoadingType"]
                else {}
            ),
        },
    }


def render(entries, skills):
    doc = {
        "schema": "mechcore.constructions",
        "constructions": [
            {k: v for k, v in body.items() if v is not None}
            for body in entries
        ],
    }
    if skills:
        doc["skills"] = [
            {k: v for k, v in skill.items() if v is not None}
            for skill in skills
        ]
    return catalog_metadata.dump_staging(doc)


def main():
    build_data.arguments(__doc__)
    named = catalog_footprints()
    entries = []
    for row in sorted(rows(), key=lambda row: row["id"]):
        check(row, named)
        entries.append(entry(row, named))
    skills = skill_rows(entries)
    OUTPUT.parent.mkdir(parents=True, exist_ok=True)
    OUTPUT.write_text(render(entries, skills), encoding="utf-8")
    print(
        f"{OUTPUT}: {len(entries)} constructions, {len(named)} checked against the catalog, "
        f"{len(skills)} skills"
    )
    return 0


def check(row, named):
    """Refuse a row this script has not understood, naming the construction."""
    id_ = row["id"]
    if row["count"] <= 0 or row["maxLife"] <= 0:
        raise SystemExit(
            f"construction {id_} ({row.get('name')}) carries count {row['count']} and "
            f"maxLife {row['maxLife']}; both are per child and must be positive"
        )
    if id_ not in named:
        return
    layout_name, width, height = named[id_]
    grid = (row["gridColumnCount"] * CELL, row["gridRowCount"] * CELL)
    if grid != (width, height):
        raise SystemExit(
            f"construction {id_} ({layout_name}) has a {grid[0]}x{grid[1]} grid and "
            f"the catalog reserves {width}x{height}"
        )


def entry(row, named):
    body = {"id": row["id"], "name": row.get("name")}
    if row["id"] in named:
        body["layout_name"] = named[row["id"]][0]
    for field in INTEGERS:
        body[snake(field)] = row[field]
    for field in FIXED:
        body[snake(field)] = row[field]["m_rawValue"]
    for field in FLAGS:
        body[snake(field)] = row[field]
    return body


if __name__ == "__main__":
    raise SystemExit(main())
