"""Extract native HUD text and sprites for the offline player (`apps/mechbench/web/public/player/`).

    uv run --project mechcore-tools --extra assets mct pack assets [--check] [--out DIR]
    mct pack assets --only officers [--check] [--out DIR]

Generates and checks:
- `officers.json`: OfficerData English names and resolved descriptions.
- `tower-cards.json`: Energy Tower and blueprint names/icons.
- `arsenal.json`: Commander skill and equipment names/effects/icons.
- `unit-panels.json`: Deployable unit portraits and technology icons/text.

Sprite extraction loads `sharedassets0.assets` once for all requested sprite
outputs. `--only officers` needs only the Python standard library and local build
exports under `work/decomp/<build>/`.
"""

from __future__ import annotations

import base64
import io
import json
from pathlib import Path
import re
import sys

from .. import build_data, env

ALL_TARGETS = ("officers", "tower-cards", "arsenal", "unit-panels")


def resolve_description(row: dict, label: str) -> str:
    """Resolve English description from whichever ConfigData term table matches `row['name']`."""
    ident = row["id"]
    name = row["name"]
    tables = [
        term.split("/")[1]
        for term, languages in build_data._terms().items()
        if term.endswith(f"/name_{ident}") and languages[0] == name
    ]
    effect = next((text for table in tables if (text := build_data.description(table, row))), "")
    effect = re.sub(r"<[^>]+>", "", effect).strip()
    if not effect or re.search(r"\{\d+\}", effect):
        sys.exit(f"{label} {ident} has no complete description")
    return effect


def level0_rows(table: str) -> dict[int, dict]:
    return {
        row["id"]: row
        for values in build_data.level0(table).values()
        if isinstance(values, list)
        for row in values
        if isinstance(row, dict) and "id" in row
    }


def load_sprites(
    data_dir: Path,
    requests: dict[str, set[tuple[int, bool, int]]],
) -> dict[tuple[str, int, bool, int], str]:
    """Decode `Sprite` assets once across every requested `(size, lossless, quality)` tuple."""
    if not requests:
        return {}
    import UnityPy  # noqa: PLC0415
    from PIL import Image  # noqa: PLC0415

    asset_env = UnityPy.load(str(data_dir / "sharedassets0.assets"))
    encoded: dict[tuple[str, int, bool, int], str] = {}
    for obj in asset_env.objects:
        if obj.type.name != "Sprite":
            continue
        sprite = obj.read()
        specs = requests.get(sprite.m_Name)
        if not specs:
            continue
        rgba = sprite.image.convert("RGBA")
        for size, lossless, quality in sorted(specs):
            thumb = rgba.copy()
            thumb.thumbnail((size, size), Image.Resampling.LANCZOS)
            stream = io.BytesIO()
            save_kwargs = {"format": "WEBP", "lossless": lossless, "method": 6}
            if quality:
                save_kwargs["quality"] = quality
            thumb.save(stream, **save_kwargs)
            encoded[(sprite.m_Name, size, lossless, quality)] = (
                "data:image/webp;base64," + base64.b64encode(stream.getvalue()).decode()
            )
    return encoded


def build_officers(catalog: dict) -> tuple[dict, str]:
    admitted = {entry["id"] for entry in catalog["officers"].values()}
    rows = build_data.container()["officerDatas"]
    out = {}
    for row in rows:
        if row["id"] not in admitted:
            continue
        text = re.sub(r"<[^>]+>", "", build_data.description("OfficerData", row)).strip()
        if not text or re.search(r"\{\d+\}", text):
            sys.exit(f"officer {row['id']} has no complete description")
        out[str(row["id"])] = {"id": row["id"], "name": row["name"], "effect": text}
    missing = set(map(str, admitted)) - out.keys()
    if missing:
        sys.exit(f"missing officers: {sorted(missing)}")
    return out, f"{len(out)} officer descriptions"


def prepare_tower_cards(catalog: dict, requests: dict[str, set[tuple[int, bool, int]]]) -> dict:
    names = {
        "energy_tower_skills": {entry["id"]: name for name, entry in catalog["energy_tower_skills"].items()},
        "blueprints": {entry["id"]: name for name, entry in catalog["blueprints"].items()},
    }
    container = build_data.container()
    result: dict = {}
    wanted: set[str] = set()
    for group, key, table in (
        ("energy", "energy_tower_skills", "energyTowerSkillDatas"),
        ("blueprints", "blueprints", "blueprints"),
    ):
        rows = {row["id"]: row for row in container[table]}
        result[group] = {str(ident): rows[ident]["iconName"] for ident in names[key]}
        wanted.update(result[group].values())
    for name in wanted:
        requests.setdefault(name, set()).add((64, True, 0))
    return {"result": result, "wanted": wanted}


def finalize_tower_cards(state: dict, encoded: dict[tuple[str, int, bool, int], str]) -> tuple[dict, str]:
    images = {
        name: encoded[(name, 64, True, 0)]
        for name in state["wanted"]
        if (name, 64, True, 0) in encoded
    }
    if missing := state["wanted"] - images.keys():
        sys.exit(f"missing native sprites: {sorted(missing)}")
    result = state["result"]
    result["images"] = {name: images[name] for name in sorted(images)}
    return (
        result,
        f"{len(result['energy'])} tower skills, {len(result['blueprints'])} blueprints, {len(images)} images",
    )


def prepare_arsenal(catalog: dict, requests: dict[str, set[tuple[int, bool, int]]]) -> dict:
    names = {
        "commander_skills": {entry["id"]: kind for kind, entry in catalog["commander_skills"].items()},
        "equipment": {entry["id"]: kind for kind, entry in catalog["equipments"].items()},
    }
    result: dict = {}
    candidates: set[str] = set()
    for group, key, table in (
        ("skills", "commander_skills", "CommanderSkillGroupData"),
        ("equipment", "equipment", "EquipmentGroupData"),
    ):
        rows = level0_rows(table)
        result[group] = {}
        for ident, kind in names[key].items():
            row = rows[ident]
            effect = resolve_description(row, group)
            icon = row["iconName"]
            result[group][str(ident)] = {"kind": kind, "name": row["name"], "effect": effect, "icon": icon}
            candidates.update([icon, icon + "_f"])
    for name in candidates:
        requests.setdefault(name, set()).add((96, True, 0))
    return {"result": result, "candidates": candidates}


def finalize_arsenal(state: dict, encoded: dict[tuple[str, int, bool, int], str]) -> tuple[dict, str]:
    images = {
        name: encoded[(name, 96, True, 0)]
        for name in state["candidates"]
        if (name, 96, True, 0) in encoded
    }
    result = state["result"]
    used: set[str] = set()
    for group in ("skills", "equipment"):
        for row in result[group].values():
            if group == "skills" and row["icon"] + "_f" in images:
                row["icon"] += "_f"
            if row["icon"] not in images:
                sys.exit(f"missing native sprite {row['icon']}")
            used.add(row["icon"])
    result["images"] = {name: images[name] for name in sorted(used)}
    return (
        result,
        f"{len(result['skills'])} skills, {len(result['equipment'])} equipment, {len(used)} images",
    )


def prepare_unit_panels(catalog: dict, requests: dict[str, set[tuple[int, bool, int]]]) -> dict:
    cards = {row["id"]: row for row in build_data.container()["cardDatas"]}
    technologies = level0_rows("TechnologyGroupData")
    units, techs = {}, {}
    wanted_order: list[str] = []
    wanted: set[str] = set()
    for unit_type, tech_map in sorted(
        catalog["technologies"].items(),
        key=lambda item: catalog["units"][item[0]]["id"],
    ):
        unit_id = catalog["units"][unit_type]["id"]
        card = cards[unit_id]
        portrait = card["advancePortraitName"]
        units[unit_type] = {"id": unit_id, "name": card["name"], "portrait": portrait}
        if portrait not in wanted:
            wanted.add(portrait)
            wanted_order.append(portrait)
        for tech in sorted(tech_map.values(), key=lambda t: t["id"]):
            row = technologies[tech["id"]]
            icon = row["iconName"]
            techs[str(row["id"])] = {
                "name": row["name"],
                "effect": resolve_description(row, "technology"),
                "icon": icon,
            }
            if icon not in wanted:
                wanted.add(icon)
                wanted_order.append(icon)

    for name in wanted:
        spec = (160, False, 90) if name.startswith("Mech_") else (64, True, 90)
        requests.setdefault(name, set()).add(spec)
    return {"units": units, "techs": techs, "wanted": wanted, "wanted_order": wanted_order}


def finalize_unit_panels(state: dict, encoded: dict[tuple[str, int, bool, int], str]) -> tuple[dict, str]:
    found = {}
    for key, uri in encoded.items():
        name, size, lossless, quality = key
        if name not in state["wanted"]:
            continue
        expected = (160, False, 90) if name.startswith("Mech_") else (64, True, 90)
        if (size, lossless, quality) == expected:
            found[name] = uri
    if missing := state["wanted"] - found.keys():
        sys.exit(f"missing native sprites: {sorted(missing)}")
    return (
        {"units": state["units"], "techs": state["techs"], "images": found},
        f"{len(state['units'])} portraits, {len(state['techs'])} technologies, {len(found)} unique images",
    )


def write_or_check(out_dir: Path, filename: str, payload: dict, check: bool, summary: str) -> None:
    output = out_dir / filename
    rendered = json.dumps(payload, ensure_ascii=False, indent=2) + "\n"
    if check:
        if not output.exists() or output.read_text(encoding="utf-8") != rendered:
            sys.exit(f"stale {output}")
    else:
        out_dir.mkdir(parents=True, exist_ok=True)
        output.write_text(rendered, encoding="utf-8")
    print(f"{filename}: {summary}")


def arguments(parser) -> None:
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--only", choices=ALL_TARGETS, nargs="+", default=list(ALL_TARGETS))
    parser.add_argument("--data", type=Path, default=None)
    parser.add_argument(
        "--out",
        "--output-dir",
        dest="output_dir",
        type=Path,
        default=None,
        help="output directory (defaults to <data_root>/apps/mechbench/web/public/player)",
    )


def main(argv: list[str] | None = None) -> int:
    args = build_data.arguments(__doc__, arguments, argv=argv)
    targets = set(args.only)
    out_dir = args.output_dir or env.default_player_out()
    data_dir = env.steam_data_dir(args.data)
    catalog = build_data.load_catalog()

    if "officers" in targets:
        payload, summary = build_officers(catalog)
        write_or_check(out_dir, "officers.json", payload, args.check, summary)

    requests: dict[str, set[tuple[int, bool, int]]] = {}
    staged = {}
    if "tower-cards" in targets:
        staged["tower-cards"] = prepare_tower_cards(catalog, requests)
    if "arsenal" in targets:
        staged["arsenal"] = prepare_arsenal(catalog, requests)
    if "unit-panels" in targets:
        staged["unit-panels"] = prepare_unit_panels(catalog, requests)

    encoded = load_sprites(data_dir, requests)
    if "tower-cards" in staged:
        payload, summary = finalize_tower_cards(staged["tower-cards"], encoded)
        write_or_check(out_dir, "tower-cards.json", payload, args.check, summary)
    if "arsenal" in staged:
        payload, summary = finalize_arsenal(staged["arsenal"], encoded)
        write_or_check(out_dir, "arsenal.json", payload, args.check, summary)
    if "unit-panels" in staged:
        payload, summary = finalize_unit_panels(staged["unit-panels"], encoded)
        write_or_check(out_dir, "unit-panels.json", payload, args.check, summary)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
