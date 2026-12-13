#!/usr/bin/env python3
"""Extract what an interceptor, a missile and a shield are (`contraptions.json`).

    python3 scripts/extract/extract-contraptions.py [--build BUILD] [--check]

Read through `scripts/build_data.py` from the `ContraptionGroupData` object of
`level0`. Its `interceptContraptionDatas` hold the interceptor a layout places:
`InterceptSystem.DoCreateFightInterceptor` makes it a building of its side, and
`InterceptEffectBase` reads the rest, its reach, the attack it deals a
projectile, and how that attack falls with every hit and comes back while it
is idle. Its `landMineContraptionDatas` hold the missile: `MineSystem` fires it
once at the nearest enemy in its trigger range, a projectile with the row's
speed, life, damage and splash, and the `buffDatas` row its `buffID` names is
written on what the projectile hits. `docs/rules/contraptions.md` states what
each field does.

One check stands between the export and the table: the row's `slotSize` has
to be the footprint `scripts/extract/catalog_metadata.py` gives an interceptor,
which was read off placements the game accepted.

A time, a distance and a rate are the FPoint Q32.32 raw integers the build
stores, with a comment reading each one; `attackNum` and `maxLife` are plain
integers.
"""

import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import build_data  # noqa: E402
from build_data import raw  # noqa: E402
import catalog_metadata  # noqa: E402

OUTPUT = catalog_metadata.extract_dir() / "contraptions.json"

# (field in the row, name here). What is left out is the client's: icon,
# description, story and audio.
INTEGERS = (
    ("maxLife", "max_life"),
    ("exp", "exp"),
    ("slotSize", "slot_size"),
    ("pathRadius", "path_radius"),
    ("pathfindingColliderPriority", "collider_priority"),
    ("attackNum", "attack"),
    ("effectType", "effect_type"),
    ("effectRangeType", "effect_range_type"),
)
FIXED = (
    ("radiusRangeMax", "range_max"),
    ("radiusRangeMin", "range_min"),
    ("prepareTime", "prepare_time"),
    ("interval", "interval"),
    ("coolingTime", "cooling_time"),
    ("riseInterval", "rise_interval"),
    ("decline", "decline"),
    ("lowerLimit", "lower_limit"),
    ("rise", "rise"),
    ("judgmentProbability", "judgment_probability"),
)


def catalog_footprint():
    for cid, (name, fp) in catalog_metadata.CONTRAPTION_SPECS.items():
        if name == "interceptor" and fp is not None:
            return cid, fp[0], fp[1]
    raise SystemExit("catalog_metadata gives the interceptor no footprint")


MISSILE_INTEGERS = (
    ("count", "count"),
    ("damage", "damage"),
    ("maxLife", "max_life"),
    ("effectType", "effect_type"),
    ("effectRangeType", "effect_range_type"),
)
MISSILE_FIXED = (
    ("range", "trigger_range"),
    ("damageRange", "splash_radius"),
    ("moveSpeed", "speed"),
)
MISSILE_FLAGS = (
    ("canBeIntercept", "interceptible"),
    ("canAttackConstruction", "can_attack_construction"),
)
# The buff's fields the fight reads; every other rate has to be zero, and the
# script refuses the row when one is not.
BUFF_RATES = {"speedChangeRate": "move_speed_rate"}
BUFF_ZERO = (
    "lifeChangeRate", "maxLifeChangeRate", "currentLifeDisposableChangeRate",
    "attackDurationChangeRate", "extraAttackDurationChangeRate", "damageChangeRate",
    "amplifyDamageRate", "attackRangeChangeRate", "extraAttackRangeChangeRate", "stepTime",
)


def missile_data(group):
    rows = [row for row in group["landMineContraptionDatas"] if not row["isTestData"]]
    if [row["id"] for row in rows] != [20001]:
        raise SystemExit(f"landMineContraptionDatas holds {[row['id'] for row in rows]}, not 20001")
    row = rows[0]
    buffs = {buff["id"]: buff for buff in build_data.container()["buffDatas"]}
    buff = buffs.get(row["buffID"])
    if buff is None:
        raise SystemExit(f"the missile names buff {row['buffID']}, which buffDatas does not hold")
    moving = [field for field in BUFF_ZERO if raw(buff.get(field, 0))]
    if moving:
        raise SystemExit(f"buff {buff['id']} moves {moving}, which this table does not carry")
    entry = {"id": row["id"]}
    if row.get("name"):
        entry["name"] = row["name"]
    entry["layout_name"] = "missile"
    for field, name in MISSILE_INTEGERS:
        entry[name] = row[field]
    for field, name in MISSILE_FIXED:
        entry[name] = raw(row[field])
    for field, name in MISSILE_FLAGS:
        entry[name] = bool(row[field])
    buff_entry = {"id": buff["id"]}
    if buff.get("name"):
        buff_entry["name"] = buff["name"]
    buff_entry.update({
        "divide": buff.get("buffDivide", 0),
        "additive": bool(buff.get("isAdditiveMode", False)),
        "debuff": bool(buff.get("debuff", False)),
        "duration": raw(buff["duration"]),
        "can_affect_construction": bool(buff.get("canAffectConstruction", False)),
    })
    for field, name in BUFF_RATES.items():
        buff_entry[name] = raw(buff.get(field, 0))
    entry["buff"] = buff_entry
    return [entry]


def shield_data(group):
    rows = [row for row in group["energyShieldContraptionDatas"] if not row["isTestData"]]
    if [row["id"] for row in rows] != [10001]:
        raise SystemExit(f"energyShieldContraptionDatas holds {[row['id'] for row in rows]}, not 10001")
    row = rows[0]
    entry = {"id": row["id"]}
    if row.get("name"):
        entry["name"] = row["name"]
    entry.update({
        "layout_name": "shield",
        "energy": row["energy"],
        "effect_type": row["effectType"],
        "effect_range_type": row["effectRangeType"],
        "radius": raw(row["range"]),
    })
    return [entry]


def render(group):
    rows = [row for row in group["interceptContraptionDatas"] if not row["isTestData"]]
    identity, width, height = catalog_footprint()
    if [row["id"] for row in rows] != [identity]:
        raise SystemExit(f"interceptContraptionDatas holds {[row['id'] for row in rows]}, not {identity}")
    row = rows[0]
    if (row["slotSize"], row["slotSize"]) != (width, height):
        raise SystemExit(f"slotSize {row['slotSize']} is not the catalog's {width} x {height}")
    if raw(row["range"]) != raw(row["radiusRangeMax"]):
        raise SystemExit("the interceptor's range and radiusRangeMax differ")
    interceptor = {"id": row["id"]}
    if row.get("name"):
        interceptor["name"] = row["name"]
    interceptor["layout_name"] = "interceptor"
    for field, name in INTEGERS:
        interceptor[name] = row[field]
    for field, name in FIXED:
        interceptor[name] = raw(row[field])
    return catalog_metadata.dump_staging({
        "schema": "mechcore.contraptions",
        "interceptors": [interceptor],
        "missiles": missile_data(group),
        "shields": shield_data(group),
    })


def main():
    arguments = build_data.arguments(__doc__, lambda parser: parser.add_argument("--check", action="store_true"))
    written = render(build_data.level0("ContraptionGroupData"))
    if arguments.check:
        if not OUTPUT.exists() or OUTPUT.read_text() != written:
            print(f"{OUTPUT} differs from the build's export", file=sys.stderr)
            return 1
        print(f"{OUTPUT} agrees with the build's export byte for byte")
        return 0
    OUTPUT.parent.mkdir(parents=True, exist_ok=True)
    OUTPUT.write_text(written)
    print(f"contraptions of build {build_data.build()} -> {OUTPUT}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
