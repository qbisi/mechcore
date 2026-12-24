"""Assemble the single-version sharded catalog under `packs/mechabellum/data/` from build exports.

Usage:
    mct pack catalog [--build BUILD] [--output-dir DIR] [--check] [--verbose]

Runs the extraction stages under `mct.pack` in-process (sharing one loaded
`mct.build_data` export cache) into a temporary staging directory and writes
the eight fixed compact-leaf JSON shards under `packs/mechabellum/data/`.
"""

from __future__ import annotations

import argparse
import contextlib
import importlib
import io
import os
import sys
import tempfile
from pathlib import Path
from typing import Any

from .. import build_data, env
from . import catalog_metadata as meta

EXTRACTOR_PIPELINE = [
    "extract_prices",
    "extract_names",
    "extract_units",
    "extract_towers",
    "extract_maps",
    "extract_constructions",
    "extract_contraptions",
    "extract_commander_skill_effects",
    "extract_technology_effects",
    "extract_equipment_effects",
    "extract_officer_effects",
    "extract_energy_tower_skill_effects",
    "extract_super_deployment",
    "extract_opening",
    "extract_reinforcements",
]


def strip_keys(mapping: dict[str, Any], *keys: str) -> dict[str, Any]:
    return {k: v for k, v in mapping.items() if k not in keys}


def clean_optional(value: Any) -> Any:
    """Recursively drop None values from dicts where Rust serde uses Option defaults."""
    if isinstance(value, dict):
        return {k: clean_optional(v) for k, v in value.items() if v is not None}
    if isinstance(value, list):
        return [clean_optional(item) for item in value]
    return value


def assemble_catalog(config_dir: Path, build: str) -> dict[str, Any]:
    names_doc = meta.load_staging(config_dir / "names.json")
    names = {
        key: (
            {unit: meta.int_keys(techs) for unit, techs in section.items()}
            if key == "technologies"
            else meta.int_keys(section)
        )
        for key, section in names_doc.items()
        if isinstance(section, dict)
    }
    loc_doc = meta.load_staging(config_dir / "localization.json")
    loc = {
        key: meta.int_keys(section)
        for key, section in loc_doc.items()
        if isinstance(section, dict)
    }
    economy = meta.load_staging(config_dir / "economy.json")
    unit_prices = {r["unit_id"]: r for r in meta.load_staging(config_dir / "unit_prices.json")["units"]}
    unit_exp_doc = meta.load_staging(config_dir / "unit_experience.json")
    unit_exp = {r["type"]: r for r in unit_exp_doc["units"]}
    reactor_doc = meta.load_staging(config_dir / "reactor_damage.json")
    reactor_scores = {r["unit_id"]: r["score"] for r in reactor_doc["units"]}
    super_dep = meta.load_staging(config_dir / "super_deployment.json")
    towers = meta.load_staging(config_dir / "towers.json")
    maps = meta.load_staging(config_dir / "maps.json")
    maps["maps"] = meta.int_keys(maps["maps"])
    constructions_doc = meta.load_staging(config_dir / "constructions.json")
    contraptions_doc = meta.load_staging(config_dir / "contraptions.json")
    cs_cooldowns = {r["id"]: r for r in meta.load_staging(config_dir / "commander_skills.json")["skills"]}
    cs_effects = meta.load_staging(config_dir / "commander_skill_effects.json")
    reinforce_items = {r["id"]: r for r in meta.load_staging(config_dir / "reinforce_items.json")["items"]}
    unit_techs_doc = meta.load_staging(config_dir / "unit_techs.json")
    tech_effects_doc = meta.load_staging(config_dir / "technology_effects.json")
    equip_effects_doc = meta.load_staging(config_dir / "equipment_effects.json")
    officers_econ_doc = meta.load_staging(config_dir / "officers.json")
    officers_eff_doc = meta.load_staging(config_dir / "officer_effects.json")
    et_eff_doc = meta.load_staging(config_dir / "energy_tower_skill_effects.json")
    advance_teams_doc = meta.load_staging(config_dir / "advance_teams.json")
    unit_reinforcements_doc = meta.load_staging(config_dir / "unit_reinforcements.json")
    opening_doc = meta.load_staging(config_dir / "opening.json")
    for field in ("officer_groups", "maps", "constructions"):
        opening_doc[field] = meta.int_keys(opening_doc[field])
    reinforcements_doc = meta.load_staging(config_dir / "reinforcements.json")
    for field in ("cards", "units", "pools", "weights", "prevented", "unit_costs"):
        reinforcements_doc[field] = meta.int_keys(reinforcements_doc[field])

    # 1. Constants
    constants = {
        "tick_rate": meta.TICK_RATE,
        "max_fight_ticks": meta.MAX_FIGHT_TICKS,
        "super_deployment": {
            "travel_time": super_dep["travel_time"],
            "life_rate": super_dep["life_rate"],
        },
        "reactor_score_rates": {
            "support": reactor_doc["support_unit_score_rate"],
            "rebirth": reactor_doc["rebirth_unit_score_rate"],
            "team_changed": reactor_doc["team_changed_unit_score_rate"],
        },
        "ground_fire": cs_effects["ground_fire"],
        "experience": {
            "assist_kill_exp_rate": unit_exp_doc["assist_kill_exp_rate"],
            "assist_exp_range": unit_exp_doc["assist_exp_range"],
        },
        "economy": {
            "technology_repeat_step": economy["technology_repeat_step"],
            "reinforce_decline": economy["reinforce_decline"],
            "round_supply": economy["round_supply"],
            "reinforce_levels": economy["reinforce_levels"],
            "default_research_limit": meta.SEMANTIC_BINDINGS["default_research_limit"],
        },
    }

    # 2. Units
    units: dict[str, Any] = {}
    unit_ids_in_units: set[int] = set()
    unit_id_to_name: dict[int, str] = {}
    for unit_path in sorted((config_dir / "units").glob("*.json")):
        raw = meta.load_staging(unit_path)
        type_name = raw["type_name"]
        uid = int(raw["unit_type_id"])
        unit_ids_in_units.add(uid)
        unit_id_to_name[uid] = type_name
        deployable = uid in meta.UNIT_SPECS
        entry: dict[str, Any] = {
            "id": uid,
            "deployable": deployable,
        }
        if deployable:
            spec_name, (w, d) = meta.UNIT_SPECS[uid]
            if spec_name != type_name:
                raise ValueError(f"unit {uid} name mismatch: {spec_name} vs {type_name}")
            entry["footprint"] = {"width": w, "depth": d}
        entry["research_limit"] = meta.UNIT_RESEARCH_LIMIT_OVERRIDES.get(
            uid, meta.SEMANTIC_BINDINGS["default_research_limit"]
        )
        for field in (
            "main_skill",
            "formation",
            "domain",
            "size",
            "max_life",
            "collision_radius",
            "move_speed",
            "rotate_speed",
            "has_body",
            "free_move",
            "independent_aim",
            "mech_search",
            "rvo",
            "underground",
            "attack",
            "extra_weapons",
            "explosion",
        ):
            if field in raw and raw[field] is not None:
                entry[field] = clean_optional(raw[field])
        if uid in unit_prices:
            p = unit_prices[uid]
            price_obj: dict[str, Any] = {
                "supply": p["supply"],
                "upgrade_supply": p["upgrade_supply"],
            }
            if p.get("unlock_supply", 0):
                price_obj["unlock_supply"] = p["unlock_supply"]
            if "wears_equipment" in p:
                price_obj["wears_equipment"] = p["wears_equipment"]
            entry["price"] = price_obj
        exp_row = unit_exp[type_name]
        entry["experience"] = {
            "upgrade_exp": exp_row["upgrade_exp"],
            "loot_exp": exp_row["loot_exp"],
        }
        entry["reactor_score"] = reactor_scores[uid]
        if uid in loc["units"]:
            entry["localization"] = loc["units"][uid]
        units[type_name] = entry
    units = dict(sorted(units.items()))

    extra_reactor_scores = {
        str(uid): score
        for uid, score in sorted(reactor_scores.items())
        if uid not in unit_ids_in_units
    }

    # 3. Tower
    strengthen_by_level = {r["level"]: r["supply"] for r in economy["tower_strengthen"]}
    tower_levels = []
    for lvl in towers["levels"]:
        item = dict(lvl)
        if lvl["level"] in strengthen_by_level:
            item["supply"] = strengthen_by_level[lvl["level"]]
        tower_levels.append(item)
    tower = {
        "footprint": meta.TOWER_FOOTPRINT,
        "local_positions": meta.TOWER_LOCAL_POSITIONS,
        "buildings": towers["buildings"],
        "destroyed_buff": towers["destroyed_buff"],
        "levels": tower_levels,
    }

    # 4. Maps
    maps_spec = {
        "maps": {str(k): v for k, v in sorted(maps["maps"].items())},
        "layouts": dict(sorted(maps["layouts"].items())),
        "map_layouts": dict(sorted(maps["map_layouts"].items())),
        "map_data": dict(sorted(maps["map_data"].items())),
        "localization": {str(k): v for k, v in sorted(loc["maps"].items())},
    }

    # 5. Constructions
    construction_recovers = {r["type"]: r["recovers"] for r in economy["constructions"]}
    construction_skills = {s["id"]: clean_optional(s) for s in constructions_doc.get("skills", [])}
    constructions: dict[str, Any] = {}
    extra_constructions: list[dict[str, Any]] = []
    for row in constructions_doc["constructions"]:
        layout_name = row.get("layout_name")
        if layout_name is not None:
            spec_name, (w, d), offsets = meta.CONSTRUCTION_SPECS[row["id"]]
            if spec_name != layout_name:
                raise ValueError(f"construction {row['id']} name mismatch: {spec_name} vs {layout_name}")
            item: dict[str, Any] = {
                "footprint": {"width": w, "depth": d},
                "segment_offsets": offsets,
                "recovers": construction_recovers[layout_name],
            }
            item.update(clean_optional(row))
            if row["damage"] != 0 and row["skill_id"] in construction_skills:
                item["skill"] = construction_skills[row["skill_id"]]
            constructions[layout_name] = item
        else:
            extra_constructions.append(clean_optional(row))
    constructions = dict(sorted(constructions.items()))

    # 6. Contraptions
    contraption_supply = {r["type"]: r["supply"] for r in economy["contraptions"]}
    contraptions: dict[str, Any] = {}
    for category, list_key in (
        ("shield", "shields"),
        ("missile", "missiles"),
        ("interceptor", "interceptors"),
    ):
        for row in contraptions_doc[list_key]:
            lname = row["layout_name"]
            spec_name, fp = meta.CONTRAPTION_SPECS[row["id"]]
            if spec_name != lname:
                raise ValueError(f"contraption {row['id']} name mismatch: {spec_name} vs {lname}")
            item = {
                "category": category,
                "id": row["id"],
                "name": row["name"],
                "supply": contraption_supply[lname],
            }
            if fp is not None:
                item["footprint"] = {"width": fp[0], "depth": fp[1]}
            item.update(clean_optional(strip_keys(row, "id", "name", "layout_name")))
            contraptions[lname] = item
    contraptions = dict(sorted(contraptions.items()))

    # 7. Commander skills
    cs_effect_by_id: dict[int, tuple[str, dict[str, Any]]] = {}
    for cat, list_key in (
        ("buff", "buff_skills"),
        ("support", "support_skills"),
        ("shield", "shield_skills"),
        ("damage", "damage_skills"),
        ("waypoint", "waypoint_skills"),
        ("terrain", "terrain_skills"),
        ("other", "other_skills"),
    ):
        for row in cs_effects[list_key]:
            cs_effect_by_id[row["id"]] = (cat, row)

    commander_skills: dict[str, Any] = {}
    for cid, snake_name in sorted(names["commander_skills"].items()):
        cat, eff_row = cs_effect_by_id[cid]
        cd = cs_cooldowns[cid]
        effect_obj: dict[str, Any] = {"category": cat}
        effect_obj.update(clean_optional(strip_keys(eff_row, "id", "name")))
        entry = {
            "id": cid,
            "name": eff_row["name"],
            "localization": loc["commander_skills"][cid],
            "cooldown": {
                "initial_cooldown": cd["initial_cooldown"],
                "cooldown": cd["cooldown"],
            },
        }
        if cid in reinforce_items:
            ri = reinforce_items[cid]
            assert ri["kind"] == "commander_skill", f"unexpected card kind for skill {cid}"
            entry["card"] = card_economy(ri)
        if snake_name in meta.BATTLE_SKILL_DEPLOYMENTS:
            entry["deployment"] = meta.BATTLE_SKILL_DEPLOYMENTS[snake_name]
        entry["effect"] = effect_obj
        commander_skills[snake_name] = entry
    commander_skills = dict(sorted(commander_skills.items()))

    # 8. Technologies
    tech_supply: dict[int, int] = {}
    for unit_row in unit_techs_doc["units"]:
        for t in unit_row["technologies"]:
            tech_supply[t["id"]] = t["supply"]
    tech_eff_by_id = {r["id"]: r for r in tech_effects_doc["technologies"]}

    technologies: dict[str, dict[str, Any]] = {}
    for unit_name, tech_map in sorted(names["technologies"].items()):
        unit_techs_out: dict[str, Any] = {}
        for tid, tech_snake in sorted(tech_map.items()):
            eff = tech_eff_by_id[tid]
            unit_techs_out[tech_snake] = {
                "id": tid,
                "name": eff["name"],
                "supply": tech_supply[tid],
                "localization": loc["technologies"][tid],
                "effect": clean_optional(strip_keys(eff, "id", "name", "unit")),
            }
        technologies[unit_name] = dict(sorted(unit_techs_out.items()))

    # 9. Equipments
    equip_eff_by_id = {r["id"]: r for r in equip_effects_doc["equipment"]}
    equipments: dict[str, Any] = {}
    for eid, snake_name in sorted(names["equipment"].items()):
        eff = equip_eff_by_id[eid]
        entry = {
            "id": eid,
            "name": eff["name"],
            "localization": loc["equipment"][eid],
        }
        if eid in reinforce_items:
            ri = reinforce_items[eid]
            assert ri["kind"] == "equipment", f"unexpected card kind for equipment {eid}"
            entry["card"] = card_economy(ri)
        entry["effect"] = clean_optional(strip_keys(eff, "id", "name"))
        equipments[snake_name] = entry
    equipments = dict(sorted(equipments.items()))

    # 10. Officers & Supply Reinforcement Officers
    officer_econ_by_id = {r["id"]: r for r in officers_econ_doc["officers"]}
    officer_eff_by_id = {r["id"]: r for r in officers_eff_doc["officers"]}
    opening_officer_rc: dict[int, int] = {
        t["id"]: t.get("reactor_core", 0)
        for t in advance_teams_doc["teams"]
        if t["kind"] == "officer"
    }

    officers: dict[str, Any] = {}
    for oid, snake_name in sorted(names["officers"].items()):
        entry = {
            "id": oid,
            "name": loc["officers"][oid]["en"],
            "localization": loc["officers"][oid],
        }
        if oid in reinforce_items:
            ri = reinforce_items[oid]
            assert ri["kind"] == "officer", f"unexpected card kind for officer {oid}"
            entry["card"] = card_economy(ri)
        if oid in opening_officer_rc:
            entry["opening_reactor_core"] = opening_officer_rc[oid]
        if oid in officer_econ_by_id:
            econ_fields = clean_optional(strip_keys(officer_econ_by_id[oid], "id", "name"))
            if econ_fields:
                entry["economy"] = econ_fields
        if oid in officer_eff_by_id:
            entry["effect"] = clean_optional(strip_keys(officer_eff_by_id[oid], "id", "name"))
        officers[snake_name] = entry
    officers = dict(sorted(officers.items()))

    supply_reinforcement_officers = [
        {
            "id": r["id"],
            "name": r["name"],
            "granted_supply": r["granted_supply"],
        }
        for r in officers_econ_doc["officers"]
        if r["id"] not in names["officers"]
    ]

    # 11. Blueprints
    blueprints_by_id = {r["id"]: r for r in economy["blueprints"]}
    blueprints: dict[str, Any] = {}
    for bid, snake_name in sorted(names["blueprints"].items()):
        row = blueprints_by_id[bid]
        entry = {
            "id": bid,
            "name": row["name"],
            "localization": loc["blueprints"][bid],
            "supply": row["supply"],
        }
        if "grants_skill" in row and row["grants_skill"] is not None:
            entry["grants_skill"] = row["grants_skill"]
        if "grants_officer" in row and row["grants_officer"] is not None:
            oid = row["grants_officer"]
            entry["grants_officer"] = oid
            if oid in officer_eff_by_id:
                entry["officer_effect"] = clean_optional(
                    strip_keys(officer_eff_by_id[oid], "id", "name")
                )
        if bid in meta.BLUEPRINT_SUCCESSORS:
            entry["successor"] = meta.BLUEPRINT_SUCCESSORS[bid]
        blueprints[snake_name] = entry
    blueprints = dict(sorted(blueprints.items()))

    # 12. Energy Tower Skills
    et_econ_by_id = {r["id"]: r for r in economy["energy_tower_skills"]}
    et_eff_by_id = {r["id"]: r for r in et_eff_doc["skills"]}
    energy_tower_skills: dict[str, Any] = {}
    for sid, snake_name in sorted(names["energy_tower_skills"].items()):
        row = et_econ_by_id[sid]
        entry = {
            "id": sid,
            "name": row["name"],
            "localization": loc["energy_tower_skills"][sid],
            "supply": row["supply"],
        }
        if row.get("granted", 0):
            entry["granted"] = row["granted"]
        if row.get("owed", 0):
            entry["owed"] = row["owed"]
        if row.get("shop_unit_level", 0):
            entry["shop_unit_level"] = row["shop_unit_level"]
        if sid in et_eff_by_id:
            entry["effect"] = clean_optional(strip_keys(et_eff_by_id[sid], "id", "name"))
        energy_tower_skills[snake_name] = entry
    energy_tower_skills = dict(sorted(energy_tower_skills.items()))

    # 13. Advance teams (unit combinations)
    advance_teams: dict[str, Any] = {}
    for team in advance_teams_doc["teams"]:
        if team["kind"] != "units":
            continue
        kinds: list[int] = []
        for u in team["units"]:
            if u not in kinds:
                kinds.append(u)
        team_name = "-".join(unit_id_to_name[u] for u in kinds)
        entry = {
            "id": team["id"],
            "units": team["units"],
        }
        if team.get("reactor_core", 0):
            entry["reactor_core"] = team["reactor_core"]
        advance_teams[team_name] = entry
    advance_teams = dict(sorted(advance_teams.items()))

    # 14. Unit reinforcements
    unit_reinforcements = [
        {
            "id": r["id"],
            "supply": r["supply"],
            "unit": r["unit"],
            "squads": r["squads"],
            "level": r["level"],
            "from_round": r["from_round"],
        }
        for r in unit_reinforcements_doc["cards"]
    ]

    # 15. Opening
    opening = {
        "officer_groups": {
            str(k): v for k, v in sorted(opening_doc["officer_groups"].items())
        },
        "unit_round_pools": opening_doc["unit_round_pools"],
        "maps": {str(k): v for k, v in sorted(opening_doc["maps"].items())},
        "constructions": {
            str(k): v for k, v in sorted(opening_doc["constructions"].items())
        },
    }

    # 16. Reinforcements
    reinforcements = {
        "ordinary_count": reinforcements_doc["ordinary_count"],
        "unit_count": reinforcements_doc["unit_count"],
        "level_four_skills": reinforcements_doc["level_four_skills"],
        "cards": {
            str(k): clean_optional(v)
            for k, v in sorted(reinforcements_doc["cards"].items())
        },
        "units": {str(k): v for k, v in sorted(reinforcements_doc["units"].items())},
        "pools": {str(k): v for k, v in sorted(reinforcements_doc["pools"].items())},
        "weights": {str(k): v for k, v in sorted(reinforcements_doc["weights"].items())},
        "prevented": {
            str(k): v for k, v in sorted(reinforcements_doc["prevented"].items())
        },
        "unit_costs": {
            str(k): v for k, v in sorted(reinforcements_doc["unit_costs"].items())
        },
    }

    return {
        "schema_version": meta.SCHEMA_VERSION,
        "build": build,
        "constants": constants,
        "bindings": meta.SEMANTIC_BINDINGS,
        "units": units,
        "extra_reactor_scores": extra_reactor_scores,
        "tower": tower,
        "maps": maps_spec,
        "constructions": constructions,
        "extra_constructions": extra_constructions,
        "contraptions": contraptions,
        "commander_skills": commander_skills,
        "technologies": technologies,
        "equipments": equipments,
        "officers": officers,
        "supply_reinforcement_officers": supply_reinforcement_officers,
        "blueprints": blueprints,
        "energy_tower_skills": energy_tower_skills,
        "advance_teams": advance_teams,
        "unit_reinforcements": unit_reinforcements,
        "opening": opening,
        "reinforcements": reinforcements,
    }


def card_economy(row: dict[str, Any]) -> dict[str, Any]:
    out: dict[str, Any] = {"supply": row["supply"]}
    if row.get("upgrade_supply", 0):
        out["upgrade_supply"] = row["upgrade_supply"]
    if row.get("round_supply", 0):
        out["round_supply"] = row["round_supply"]
    return out


def run_extractors(staging_dir: Path, build: str, *, verbose: bool = False) -> None:
    prev_dir = os.environ.get("MECHCORE_EXTRACT_DIR")
    os.environ["MECHCORE_EXTRACT_DIR"] = str(staging_dir)
    (staging_dir / "units").mkdir(parents=True, exist_ok=True)
    # Pre-warm shared build export cache once across all extractors.
    build_data.select(build)
    try:
        for module_name in EXTRACTOR_PIPELINE:
            module = importlib.import_module(f".{module_name}", __package__)
            captured = io.StringIO() if not verbose else None
            cm = contextlib.redirect_stdout(captured) if captured is not None else contextlib.nullcontext()
            try:
                with cm:
                    rc = module.main(["--build", build])
                if rc not in (None, 0):
                    if captured is not None and captured.getvalue():
                        sys.stdout.write(captured.getvalue())
                    raise SystemExit(f"{module_name} failed ({rc})")
            except SystemExit as exc:
                if exc.code not in (None, 0):
                    if captured is not None and captured.getvalue():
                        sys.stdout.write(captured.getvalue())
                    raise SystemExit(f"{module_name} failed ({exc.code})") from exc
            except Exception:
                if captured is not None and captured.getvalue():
                    sys.stdout.write(captured.getvalue())
                raise
    finally:
        if prev_dir is None:
            os.environ.pop("MECHCORE_EXTRACT_DIR", None)
        else:
            os.environ["MECHCORE_EXTRACT_DIR"] = prev_dir


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--build",
        default=None,
        help="Game build version (defaults to GAME_VERSION).",
    )
    parser.add_argument(
        "--output-dir",
        type=Path,
        default=None,
        help="Output catalog shard directory (defaults to packs/mechabellum/data/).",
    )
    parser.add_argument(
        "--check",
        action="store_true",
        help="Verify that all eight existing catalog shards match the assembled catalog byte-for-byte.",
    )
    parser.add_argument(
        "-v",
        "--verbose",
        action="store_true",
        help="Show per-extractor staging logs.",
    )
    args = parser.parse_args(argv)

    root = env.data_root()
    build = args.build or env.game_version()
    output_dir = args.output_dir or env.catalogs_dir()

    with tempfile.TemporaryDirectory(prefix="mechcore-extract-") as tmp:
        staging = Path(tmp)
        run_extractors(staging, build, verbose=args.verbose)
        catalog = assemble_catalog(staging, build)

    shards = build_data.split_catalog_shards(catalog)
    rendered = {
        name: build_data.format_compact_leaf_json(payload) + "\n"
        for name, payload in shards.items()
    }

    display_dir = output_dir.relative_to(root) if output_dir.is_relative_to(root) else output_dir
    if args.check:
        mismatches = []
        for name, text in rendered.items():
            path = output_dir / name
            if not path.exists():
                mismatches.append(f"{path} does not exist")
            elif path.read_text(encoding="utf-8") != text:
                mismatches.append(f"{path} differs from assembled catalog")
        if mismatches:
            sys.exit("\n".join(mismatches))
        print(f"{display_dir}/ ({len(rendered)} shards) agrees with the build's export byte for byte")
        return 0

    output_dir.mkdir(parents=True, exist_ok=True)
    total_bytes = 0
    for name, text in rendered.items():
        path = output_dir / name
        path.write_text(text, encoding="utf-8")
        total_bytes += len(text.encode("utf-8"))
    print(f"wrote {len(rendered)} shards under {display_dir}/ ({total_bytes:,} bytes)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
