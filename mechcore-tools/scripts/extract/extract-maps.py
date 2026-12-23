#!/usr/bin/env python3
"""Extract what each standard 1v1 map puts on the board (`maps.json`).

    python3 scripts/extract/extract-maps.py [--build BUILD] [--check]

Read through `scripts/build_data.py`. A map is a `matchSettings` row, one of
`extract_opening.MAPS`, whose `mapData` names a `MapData` of `sharedassets0`;
several rows share one. Its `buildingDatas` are every building the map places,
in the order `FightBuildingLoader.Load` creates them:

* a tower, which a team owns, is created by `FightController.CreateFightTower`
  and is in `towers.json`, so here it is only its place in the order and
  where it stands;
* every other building is a neutral `FightCrystal`. When its
  `enablePathfinding` holds, the `FightCrystal` constructor gives it an
  `RVOControllerFixed` whose radius is the row's `radius` and whose collider
  priority is its `pathfindingColliderPriority`. One without runs no
  controller, takes no part in a fight's movement, and is left out.

A position and a radius are the FPoint Q32.32 raw integers the build stores,
because a crystal stands at fractions of a metre. `docs/rules/map.md` states
what a crystal does in a fight.

A map data also names its `MapLayout` (`layoutName`): one `PlayerTerritory`
per seat, each a main region and the regions beside it. A region is a
`MapRegion`: an id, a rectangle in whole world metres (`MapRect`, its least
corner and its size), the way it faces (`Facing`), and the round it opens
(`activeRound`). `docs/rules/map.md` states what the regions are.
"""

import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import build_data  # noqa: E402
from build_data import ONE  # noqa: E402
import catalog_metadata  # noqa: E402
from extract_opening import MAPS  # noqa: E402

OUTPUT = catalog_metadata.extract_dir() / "maps.json"
FACINGS = ["forward", "right", "back", "left"]


def raw(value):
    return value["m_rawValue"]


def render(structure):
    settings = {row["id"]: row for row in structure["matchSettings"]}
    missing = [map_id for map_id in MAPS if map_id not in settings]
    if missing:
        raise SystemExit(f"matchSettings holds no row for {missing}")
    maps = {}
    names = []
    for map_id in MAPS:
        name = settings[map_id]["mapData"]
        maps[str(map_id)] = name
        if name not in names:
            names.append(name)
    all_data = build_data.shared("MapData")
    layouts_by_name = {}
    layouts = []
    for name in names:
        if name not in all_data:
            raise SystemExit(f"sharedassets0 holds no MapData {name}")
        layout = all_data[name]["layoutName"]
        layouts_by_name[name] = layout
        if layout not in layouts:
            layouts.append(layout)
    all_layouts = build_data.shared("MapLayout")
    map_layouts = {}
    for layout in layouts:
        if layout not in all_layouts:
            raise SystemExit(f"sharedassets0 holds no MapLayout {layout}")
        territories = []
        for territory in all_layouts[layout]["playerTerritories"]:
            if territory["useCustomStartPosition"]:
                raise SystemExit(f"{layout} starts a territory at a custom position")
            territories.append({
                "main_region": territory["mainRegionID"],
                "regions": [
                    {
                        "id": region["id"],
                        "x_min": region["bound"]["rect"]["m_XMin"],
                        "y_min": region["bound"]["rect"]["m_YMin"],
                        "width": region["bound"]["rect"]["m_Width"],
                        "height": region["bound"]["rect"]["m_Height"],
                        "facing": FACINGS[region["facing"]],
                        "active_round": region["activeRound"],
                    }
                    for region in territory["regions"]
                ],
            })
        map_layouts[layout] = territories
    map_data = {}
    for name in names:
        rows = all_data[name]["buildingDatas"]
        if [row["index"] for row in rows] != list(range(len(rows))):
            raise SystemExit(f"{name} does not list its buildings in index order")
        entries = []
        for row in rows:
            x, z = raw(row["position"]["x"]), raw(row["position"]["y"])
            if row["teamType"] >= 0:
                if x % ONE or z % ONE:
                    raise SystemExit(f"{name} places a tower at a fraction of a metre")
                entries.append({
                    "kind": "tower",
                    "team_id": row["teamType"],
                    "building_type_id": row["buildingType"],
                    "x": x // ONE,
                    "z": z // ONE,
                })
            elif row["enablePathfinding"]:
                entries.append({
                    "kind": "crystal",
                    "x": x,
                    "z": z,
                    "radius": raw(row["radius"]),
                    "collider_priority": row["pathfindingColliderPriority"],
                    "life": row["life"],
                    "strength": row["strength"],
                })
        map_data[name] = entries
    return catalog_metadata.dump_staging({
        "schema": "mechcore.maps",
        "maps": maps,
        "layouts": layouts_by_name,
        "map_layouts": map_layouts,
        "map_data": map_data,
    })


def main():
    arguments = build_data.arguments(__doc__, lambda parser: parser.add_argument("--check", action="store_true"))
    written = render(build_data.container())
    if arguments.check:
        if not OUTPUT.exists() or OUTPUT.read_text() != written:
            print(f"{OUTPUT} differs from the build's export", file=sys.stderr)
            return 1
        print(f"{OUTPUT} agrees with the build's export byte for byte")
        return 0
    OUTPUT.parent.mkdir(parents=True, exist_ok=True)
    OUTPUT.write_text(written)
    print(f"maps of build {build_data.build()} -> {OUTPUT}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
