"""Build-pinned layout geometry, battle-skill placement rules, and semantic bindings.

These are the measured or documented build facts that complement the typed
AssetRipper exports read through `scripts/build_data.py` when assembling
the shards under `catalogs/`.
"""

from __future__ import annotations

import json
import os
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[3]
SCHEMA_VERSION = 1


def extract_dir(build: str | None = None) -> Path:
    """Return the staging directory for intermediate extracted JSON files.

    Honors `MECHCORE_EXTRACT_DIR` when invoked by `build-catalog.py`, and
    otherwise defaults to `work/extract/<build>` (never `config/`).
    """
    override = os.environ.get("MECHCORE_EXTRACT_DIR")
    if override:
        return Path(override)
    version = build or (ROOT / "GAME_VERSION").read_text(encoding="utf-8").strip()
    return ROOT / "work" / "extract" / version


def dump_staging(data: Any) -> str:
    """Render a staging document as pretty UTF-8 JSON."""
    return json.dumps(data, indent=2, ensure_ascii=False) + "\n"


def write_staging(path: Path, data: Any) -> str:
    """Write a staging JSON file and return the rendered text."""
    text = dump_staging(data)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")
    return text


def load_staging(path: Path) -> Any:
    """Read a staging JSON file."""
    return json.loads(path.read_text(encoding="utf-8"))


def int_keys(mapping: dict[str, Any]) -> dict[int, Any]:
    """Convert JSON string object keys back to integers."""
    return {int(k): v for k, v in mapping.items()}

TICK_RATE = 20
MAX_FIGHT_TICKS = 2360

# Deployable units: unit_type_id -> (canonical_name, (width, depth)).
UNIT_SPECS: dict[int, tuple[str, tuple[int, int]]] = {
    1: ("fortress", (40, 40)),
    2: ("marksman", (20, 20)),
    3: ("vulcan", (40, 40)),
    4: ("melting_point", (40, 40)),
    5: ("rhino", (30, 30)),
    6: ("wasp", (50, 20)),
    7: ("mustang", (50, 20)),
    8: ("steel_ball", (50, 20)),
    9: ("fang", (50, 20)),
    10: ("crawler", (50, 20)),
    11: ("overlord", (50, 50)),
    12: ("stormcaller", (50, 20)),
    13: ("sledgehammer", (50, 20)),
    14: ("hacker", (30, 30)),
    15: ("arclight", (20, 20)),
    16: ("phoenix", (40, 20)),
    17: ("war_factory", (70, 70)),
    18: ("wraith", (30, 30)),
    19: ("scorpion", (30, 30)),
    20: ("fire_badger", (50, 20)),
    21: ("sabertooth", (30, 30)),
    22: ("typhoon", (40, 20)),
    23: ("sandworm", (40, 40)),
    24: ("tarantula", (30, 30)),
    25: ("phantom_ray", (50, 20)),
    26: ("farseer", (30, 30)),
    27: ("raiden", (40, 40)),
    28: ("hound", (40, 20)),
    29: ("abyss", (70, 70)),
    30: ("void_eye", (40, 20)),
    31: ("vortex", (20, 20)),
    32: ("centurion", (30, 30)),
    2002: ("mountain", (70, 70)),
}

# Spawned-only unit IDs that have combat configs but cannot be deployed directly.
SPAWNED_UNIT_NAMES: dict[int, str] = {
    1001: "larva",
    1002: "spider_mine",
}

# Units with a non-default research limit (Titan units allow 6 technologies).
UNIT_RESEARCH_LIMIT_OVERRIDES: dict[int, int] = {
    17: 6,
    29: 6,
    2002: 6,
}

# Layout-placeable constructions: id -> (layout_name, (width, depth), segment_offsets).
CONSTRUCTION_SPECS: dict[int, tuple[str, tuple[int, int], list[int]]] = {
    1: ("defensive_wall", (60, 10), [-24, -12, 0, 12, 24]),
    2: ("anti_armor_turret", (20, 20), [0]),
    3: ("rapid_fire_turret", (20, 20), [0]),
}

# Deployable contraptions: id -> (layout_name, optional (width, depth)).
CONTRAPTION_SPECS: dict[int, tuple[str, tuple[int, int] | None]] = {
    10001: ("shield", None),
    20001: ("missile", None),
    30001: ("interceptor", (30, 30)),
}

TOWER_FOOTPRINT = {"width": 20, "depth": 20}
TOWER_LOCAL_POSITIONS = [
    {"name": "energy_tower", "index": 0, "position": {"x": -140, "y": -170}},
    {"name": "research_center", "index": 1, "position": {"x": 140, "y": -170}},
]

# Battle-skill deployment geometry and placement rules keyed by canonical skill name.
BATTLE_SKILL_DEPLOYMENTS: dict[str, dict] = {
    "incendiary_bomb": {
        "positions": 2,
        "shape": {"type": "line", "width": 40},
        "map_rule": "overlap",
    },
    "electromagnetic_impact": {
        "positions": 1,
        "shape": {"type": "circle", "radius": 60},
        "map_rule": "overlap",
    },
    "electromagnetic_blast": {
        "positions": 1,
        "shape": {"type": "circle", "radius": 130},
        "map_rule": "overlap",
    },
    "photon_emission": {
        "positions": 1,
        "shape": {"type": "circle", "radius": 110},
        "map_rule": "overlap",
    },
    "missile_strike": {
        "positions": 1,
        "shape": {"type": "circle", "radius": 40},
        "map_rule": "overlap",
    },
    "heavy_missile_strike": {
        "positions": 1,
        "shape": {"type": "circle", "radius": 40},
        "map_rule": "overlap",
    },
    "orbital_bombardment": {
        "positions": 1,
        "shape": {"type": "random_circle", "outer_radius": 130, "radius": 30},
        "map_rule": "overlap",
    },
    "nuke": {
        "positions": 1,
        "shape": {"type": "circle", "radius": 100},
        "map_rule": "overlap",
    },
    "lightning_storm": {
        "positions": 1,
        "shape": {"type": "random_circle", "outer_radius": 130, "radius": 30},
        "map_rule": "overlap",
    },
    "ion_blast": {
        "positions": 2,
        "shape": {"type": "line", "width": 20},
        "map_rule": "overlap",
    },
    "orbital_javelin": {
        "positions": 1,
        "shape": {"type": "circle", "radius": 30},
        "map_rule": "overlap",
    },
    "sticky_oil_bomb": {
        "positions": 2,
        "shape": {"type": "line", "width": 30},
        "map_rule": "overlap",
    },
    "acid_blast": {
        "positions": 2,
        "shape": {"type": "line", "width": 40},
        "map_rule": "overlap",
    },
    "smoke_bomb": {
        "positions": 2,
        "shape": {"type": "line", "width": 50},
        "map_rule": "overlap",
    },
    "shield_airdrop": {
        "positions": 1,
        "shape": {"type": "circle", "radius": 70},
        "map_rule": "center",
        "tower_exclusion_radius": 70,
    },
    "underground_threat": {
        "positions": 1,
        "shape": {"type": "circle", "radius": 32},
        "map_rule": "contained",
        "tower_exclusion_radius": 32,
    },
    "rhino_assault": {
        "positions": 1,
        "shape": {"type": "circle", "radius": 20},
        "map_rule": "contained",
        "tower_exclusion_radius": 20,
    },
    "wasp_swarm": {
        "positions": 1,
        "shape": {"type": "circle", "radius": 25},
        "map_rule": "contained",
        "tower_exclusion_radius": 25,
    },
    "mobilize_battleship": {
        "positions": 1,
        "shape": {"type": "circle", "radius": 25},
        "map_rule": "contained",
        "tower_exclusion_radius": 25,
    },
    "vulcans_descent": {
        "positions": 1,
        "shape": {"type": "circle", "radius": 25},
        "map_rule": "contained",
        "tower_exclusion_radius": 25,
    },
    "mobile_beacon": {
        "positions": 3,
        "shape": {"type": "path", "width": 40, "max_segment": 200},
        "map_rule": "contained",
    },
    "mobile_beacon_card": {
        "positions": 3,
        "shape": {"type": "path", "width": 40, "max_segment": 200},
        "map_rule": "contained",
    },
}

# Research Center blueprint upgrade chain successors: first_blueprint_id -> next_blueprint_id.
BLUEPRINT_SUCCESSORS: dict[int, int] = {
    4: 401,
    5: 501,
}

# Semantic ID bindings replacing hardcoded Rust build constants.
SEMANTIC_BINDINGS = {
    "chain_blueprints": [[4, 20310], [401, 20311], [5, 20300], [501, 20301]],
    "mobility_equipments": [13040001],
    "mobility_techs": [[1606, "wasp"], [1611, "overlord"], [1616, "phoenix"]],
    "redeploy_skills": [1000001],
    "recovery_skills": [900001, 900002, 900003, 900004],
    "training_skills": [1100001],
    "mass_recruit_skills": [3],
    "extra_deployment_officers": [10004],
    "fight_visible_energy_tower_skills": [5, 6],
    "standing_shield_skill": 800001,
    "standing_oil_skill": 400002,
    "default_research_limit": 4,
}
