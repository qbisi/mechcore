"""The build's data, as `mct decomp run` exports it, for the extractors.

Every extractor in `mct.pack` reads the game's tables through this module and
nothing else: no path id, no hand-written field parser, no build number of
its own. The build is the version `GAME_VERSION` names unless a command is
given `--build`, and its export is `<work_root>/decomp/<build>/`, which
`mct decomp run` generates locally from the installed game.

    container()            ConfigDataContainer.m_Structure
    level0("Class")        the m_Structure of a level0 data object, e.g. MechSkillGroupData
    shared("Class")        {name: m_Structure} of a class sharedassets0 holds, e.g. MapLayout
    names("Table")         {row id: {"en": ..., "zh": ...}} from the configuration's localization

Every row these return has its `name` in the game's English, or none: a
row's own `name` is the developers' Chinese label, and the localization's
English name replaces it. A row the game never shows, such as an internal
buff, has no English name, and its `name` is dropped.
    description("Table", row)   a row's English description, its {n} placeholders filled from descParams
    in_standard(row)       whether a row can appear outside Interstellar Expedition
"""

from __future__ import annotations

import argparse
import functools
import json
import pathlib
import re
import sys

from . import env

ONE = 1 << 32  # FPoint Q32.32
# `limitedScene` values that are Interstellar Expedition (`matchSettings` with
# `serverSubType` 8 and 9). mechcore models no scene of that mode.
EXPEDITION_SCENES = {8, 9}

# Fixed, versionless domain shards that assemble the single active BuildCatalog.
CATALOG_SHARD_KEYS: tuple[tuple[str, tuple[str, ...]], ...] = (
    (
        "meta.json",
        (
            "schema_version",
            "build",
            "constants",
            "bindings",
            "tower",
            "opening",
            "advance_teams",
            "blueprints",
            "energy_tower_skills",
            "constructions",
            "extra_constructions",
            "contraptions",
            "extra_reactor_scores",
        ),
    ),
    ("units.json", ("units",)),
    ("technologies.json", ("technologies",)),
    ("maps.json", ("maps",)),
    ("commander_skills.json", ("commander_skills",)),
    ("equipments.json", ("equipments",)),
    ("officers.json", ("officers", "supply_reinforcement_officers")),
    ("reinforcements.json", ("unit_reinforcements", "reinforcements")),
)
CATALOG_SHARDS: tuple[str, ...] = tuple(name for name, _ in CATALOG_SHARD_KEYS)
CATALOG_COMPAT_FILES: tuple[str, ...] = ("aliases.json", "retired.json")


def _is_scalar(value) -> bool:
    return value is None or isinstance(value, (bool, int, float, str))


def _is_tiny_leaf(value, depth: int = 0) -> bool:
    if _is_scalar(value):
        return True
    if depth >= 2:
        return False
    if isinstance(value, list):
        return len(value) <= 16 and all(_is_tiny_leaf(item, depth + 1) for item in value)
    if isinstance(value, dict):
        return len(value) <= 8 and all(_is_tiny_leaf(val, depth + 1) for val in value.values())
    return False


def format_compact_leaf_json(value, indent: int = 0, max_width: int = 160) -> str:
    """Deterministic JSON formatter keeping small leaf arrays/objects on one line."""
    pad = "  " * indent
    if indent > 0 and _is_tiny_leaf(value):
        inline = json.dumps(value, ensure_ascii=False)
        if len(pad) + len(inline) <= max_width:
            return inline
    if isinstance(value, list):
        if not value:
            return "[]"
        items = [f"{pad}  {format_compact_leaf_json(item, indent + 1, max_width)}" for item in value]
        return "[\n" + ",\n".join(items) + "\n" + pad + "]"
    if isinstance(value, dict):
        if not value:
            return "{}"
        items = [
            f"{pad}  {json.dumps(k, ensure_ascii=False)}: {format_compact_leaf_json(v, indent + 1, max_width)}"
            for k, v in value.items()
        ]
        return "{\n" + ",\n".join(items) + "\n" + pad + "}"
    return json.dumps(value, ensure_ascii=False)


def split_catalog_shards(catalog: dict) -> dict[str, dict]:
    """Split a full BuildCatalog dict into the eight fixed domain shards."""
    assigned: set[str] = set()
    shards: dict[str, dict] = {}
    for filename, keys in CATALOG_SHARD_KEYS:
        shard = {}
        for key in keys:
            if key in catalog:
                shard[key] = catalog[key]
                assigned.add(key)
        shards[filename] = shard
    extra = sorted(set(catalog) - assigned)
    if extra:
        raise ValueError(f"unassigned catalog top-level keys: {extra}")
    return shards


def load_catalog(catalogs_dir: pathlib.Path | None = None) -> dict:
    """Load and assemble the active single-version BuildCatalog from its shards."""
    base = catalogs_dir or env.catalogs_dir()
    merged: dict = {}
    for filename in CATALOG_SHARDS:
        path = base / filename
        data = json.loads(path.read_text(encoding="utf-8"))
        for key, value in data.items():
            if key in merged:
                raise ValueError(f"duplicate catalog key {key!r} in {path}")
            merged[key] = value
    return merged


def configured_build(data_root: pathlib.Path | None = None) -> str:
    try:
        return env.game_version(data_root)
    except (FileNotFoundError, ValueError) as exc:
        sys.exit(str(exc))


def arguments(description: str, extra=None, argv: list[str] | None = None) -> argparse.Namespace:
    """Parse `--build`, `--data-root`, and whatever else a command adds; select the build."""
    parser = argparse.ArgumentParser(
        description=description,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    parser.add_argument("--data-root", type=pathlib.Path, default=None, help="game data root containing GAME_VERSION")
    parser.add_argument("--build", default=None, help="a build under work/decomp; GAME_VERSION's by default")
    if extra:
        extra(parser)
    parsed = parser.parse_args(argv)
    if parsed.data_root is not None:
        env.set_data_root(parsed.data_root)
    select(parsed.build or configured_build())
    return parsed


_build: str | None = None
_decomp_dir: pathlib.Path | None = None


def select(build: str) -> None:
    global _build, _decomp_dir
    decomp = env.decomp_root()
    if _build == build and _decomp_dir == decomp:
        return
    directory = decomp / build
    if not (directory / "config-data-container.json").exists():
        sys.exit(
            f"no export of build {build} under {decomp}; run "
            "`mct decomp run` on a machine with that game version installed"
        )
    _build = build
    _decomp_dir = decomp
    _load.cache_clear()
    _terms.cache_clear()
    _english_by_row.cache_clear()
    container.cache_clear()
    level0.cache_clear()


def build() -> str:
    if _build is None or _decomp_dir != env.decomp_root():
        select(configured_build())
    assert _build is not None
    return _build


@functools.cache
def _load(relative: str):
    path = env.decomp_root() / build() / relative
    if not path.exists():
        sys.exit(f"build {build()} has no {relative}; rerun `mct decomp run --force config`")
    return json.loads(path.read_text(encoding="utf-8"))


@functools.cache
def container():
    return _in_english(_load("config-data-container.json")["m_Structure"])


@functools.cache
def level0(name: str):
    return _in_english(_load(f"level0/{name}.json")["m_Structure"])


def shared(name: str):
    directory = env.decomp_root() / build() / "sharedassets0" / name
    if directory.is_dir():
        return {
            path.stem: _load(f"sharedassets0/{name}/{path.name}")["m_Structure"]
            for path in sorted(directory.glob("*.json"))
        }
    return {name: _load(f"sharedassets0/{name}.json")["m_Structure"]}


@functools.cache
def _terms():
    source = _load("resources/LanguageSourceAsset.json")["m_Structure"]["mSource"]
    languages = [language["Name"] for language in source["mLanguages"]]
    english, chinese = languages.index("English"), languages.index("简体中文")
    return {term["Term"]: (term["Languages"][english], term["Languages"][chinese]) for term in source["mTerms"]}


def names(table: str):
    """The official English and Simplified Chinese name of every row of a config table."""
    prefix = f"ConfigData/{table}/name_"
    return {
        int(term[len(prefix):]): {"en": english, "zh": chinese}
        for term, (english, chinese) in _terms().items()
        if term.startswith(prefix) and term[len(prefix):].isdigit()
    }


@functools.cache
def _english_by_row():
    """{(row id, Chinese name): English name} over every table's name terms."""
    found = {}
    for term, (english, chinese) in _terms().items():
        match = re.fullmatch(r"ConfigData/\w+/name_(\d+)", term)
        if match and english:
            key = (int(match.group(1)), chinese)
            if found.get(key, english) != english:
                sys.exit(f"row {key[0]} named {chinese!r} has two English names")
            found[key] = english
    return found


def _in_english(value):
    """`value` with every row's `name` replaced by its English one, or dropped.

    The English name is the localization term whose row id and Chinese text
    are the row's: the two together pick one term.
    """
    if isinstance(value, list):
        return [_in_english(item) for item in value]
    if not isinstance(value, dict):
        return value
    value = {key: _in_english(item) for key, item in value.items()}
    if isinstance(value.get("id"), int) and isinstance(value.get("name"), str):
        english = _english_by_row().get((value["id"], value["name"]))
        if english:
            value["name"] = english
        else:
            del value["name"]
    return value


def snake(text: str) -> str:
    """Spell an English display name as a document identifier."""
    return re.sub(r"[^a-z0-9]+", "_", text.lower().replace("'", "")).strip("_")


def raw(value):
    """Unwrap an exported FPoint, preserving any plain value as it stands."""
    return value["m_rawValue"] if isinstance(value, dict) else value


def description(table: str, row: dict) -> str:
    """A row's English description as the game shows it: `{n}` is the n-th of `descParams`."""
    text = _terms().get(f"ConfigData/{table}/description_{row['id']}", ("", ""))[0]
    params = (row.get("descParams") or "").split(";")
    return re.sub(
        r"\{(\d+)\}",
        lambda match: params[int(match.group(1))] if int(match.group(1)) < len(params) else match.group(0),
        text,
    )


def in_standard(row: dict) -> bool:
    """A row limited to Expedition scenes only is not part of any mode mechcore models."""
    scenes = row.get("limitedScene")
    return not scenes or not set(scenes) <= EXPEDITION_SCENES
