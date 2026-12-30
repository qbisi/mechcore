#!/usr/bin/env python3
"""Check what a machine can check about the documents and ModPack v2 packs.

Relative links resolve, section anchors exist, readmes are spelled README.md,
no document repeats a paragraph unintentionally, no redundant version pins appear,
ModPack v2 manifest and zero-ID rules/ contract, and no tracked file carries
stray 5-part version pins. When the optional commercial alignment directory
(`packs/mechabellum/`) is present, this script also validates Mechabellum pack
v2 structure and alignment to GAME_VERSION; when absent (such as in a clean
reference-pack-only core export), the commercial check auto-skips cleanly.

Run from the repository root: python3 scripts/check/check-docs.py
"""

import argparse
import json
import re
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]

SLUG_RE = re.compile(r"^[a-z][a-z0-9_]{0,63}$")

MODE_FILES = (
    "mode.json",
    "economy.json",
    "opening.json",
    "reinforcements.json",
)

COMPAT_V2_FILES = ("native_ids.json", "aliases.json")

SKIP_WALK_DIRS = {"target", ".git", ".venv", "work", "node_modules"}

# Optional commercial alignment roots that may be absent in a stripped
# reference-pack-only core export. When one of these roots is present in the
# repository, links pointing into it are validated strictly; when absent, links
# targeting that omitted subtree are skipped cleanly.
OPTIONAL_COMMERCIAL_ROOTS = (
    Path("packs") / "mechabellum",
    Path("tests"),
    Path("GAME_VERSION"),
)

LINK = re.compile(r"\[[^\]]*\]\(([^)]+)\)")
FENCE = re.compile(r"^\s*```")
HEADING = re.compile(r"^(#{1,6})\s+(.*?)\s*$")


def tracked_markdown(root=REPO):
    if (root / ".git").exists():
        out = subprocess.run(
            ["git", "ls-files", "--cached", "--others", "--exclude-standard", "*.md"],
            cwd=root,
            capture_output=True,
            text=True,
            check=True,
        )
        return sorted({Path(line) for line in out.stdout.split() if line and (root / line).exists()})
    return sorted(
        path.relative_to(root)
        for path in root.rglob("*.md")
        if not any(part in SKIP_WALK_DIRS for part in path.relative_to(root).parts)
    )


def outside_fences(text):
    """Yield (line number, line) for lines that are not inside a code fence."""
    fenced = False
    for number, line in enumerate(text.split("\n"), 1):
        if FENCE.match(line):
            fenced = not fenced
            continue
        if not fenced:
            yield number, line


def slug(title):
    """GitHub's heading anchor: lowercased, punctuation dropped, spaces hyphened."""
    text = title.replace("`", "")
    text = re.sub(r"[^\w\s-]", "", text, flags=re.UNICODE)
    return re.sub(r"\s+", "-", text.strip()).lower()


def headings(path, root=REPO):
    text = (root / path).read_text(encoding="utf-8")
    return [(len(m.group(1)), m.group(2)) for _, line in outside_fences(text)
            for m in [HEADING.match(line)] if m]


def check_links(paths, fail, root=REPO):
    anchors = {str(p): {slug(t) for _, t in headings(p, root)} for p in paths}
    for path in paths:
        text = (root / path).read_text(encoding="utf-8")
        for number, line in outside_fences(text):
            for match in LINK.finditer(line):
                target = match.group(1).strip()
                if target.startswith(("http://", "https://", "mailto:")):
                    continue
                file_part, _, anchor = target.partition("#")
                where = f"{path}:{number}"
                if not file_part:
                    if anchor and anchor not in anchors[str(path)]:
                        fail(f"{where}: no heading for anchor #{anchor}")
                    continue
                resolved = ((root / path).parent / file_part).resolve()
                try:
                    rel_target = resolved.relative_to(root.resolve())
                except ValueError:
                    fail(f"{where}: link escapes repository root: {target}")
                    continue
                if not resolved.exists():
                    if any(
                        (rel_target == opt or opt in rel_target.parents)
                        and not (root / opt).exists()
                        for opt in OPTIONAL_COMMERCIAL_ROOTS
                    ):
                        continue
                    fail(f"{where}: broken link {target}")
                    continue
                key = str(rel_target)
                if anchor and key in anchors and anchor not in anchors[key]:
                    fail(f"{where}: {file_part} has no heading for #{anchor}")


def check_readme_naming(fail, root=REPO):
    for path in root.rglob("readme*.md"):
        if any(part in SKIP_WALK_DIRS for part in path.relative_to(root).parts):
            continue
        fail(f"{path.relative_to(root)}: readmes are spelled README.md")


def check_repeated_paragraphs(paths, fail, root=REPO):
    """Refuse a document that says the same paragraph twice."""
    for path in paths:
        text = (root / path).read_text(encoding="utf-8")
        seen = set()
        fenced = False
        paragraph = []
        blocks = []
        for line in text.splitlines() + [""]:
            if line.startswith("```"):
                fenced = not fenced
                paragraph = []
                continue
            if fenced:
                continue
            if line.strip():
                paragraph.append(line.strip())
            elif paragraph:
                blocks.append(" ".join(paragraph))
                paragraph = []
        for block in blocks:
            if len(block) < 80 or block.startswith("|"):
                continue
            if block in seen:
                fail(f"{path}: a paragraph appears twice: {block[:60]}...")
                break
            seen.add(block)


# The game version is written once, in GAME_VERSION; everything else reads it.
# A five-part version string, or a build named by number, anywhere else is a
# second pin that nothing keeps in step.
VERSION_PIN = re.compile(r"\b[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+\b|\b[Bb]uild[- ][0-9]{3,}\b")
VERSION_WRITERS = {"GAME_VERSION", "packs/mechabellum/pack.json"}


def check_version_pins(fail, root=REPO):
    if (root / ".git").exists():
        listed = subprocess.run(
            ["git", "ls-files", "--cached", "--others", "--exclude-standard", "-z"],
            cwd=root,
            check=True,
            capture_output=True,
        ).stdout.decode().split("\0")
        names = [name for name in listed if name]
    else:
        names = [
            str(path.relative_to(root))
            for path in sorted(root.rglob("*"))
            if path.is_file()
            and not any(part in SKIP_WALK_DIRS for part in path.relative_to(root).parts)
        ]
    for name in names:
        if name in VERSION_WRITERS:
            continue
        try:
            text = (root / name).read_text(encoding="utf-8")
        except (UnicodeDecodeError, FileNotFoundError, IsADirectoryError):
            continue
        for number, line in enumerate(text.splitlines(), 1):
            match = VERSION_PIN.search(line)
            if match and not match.group(0).startswith("0.0.0.0."):
                fail(f"{name}:{number}: names a game version ({match.group(0)}); GAME_VERSION is the only place")


def _load_json_object(path: Path, label: str, fail):
    if not path.is_file():
        fail(f"{label}: missing required file")
        return None
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except json.JSONDecodeError as exc:
        fail(f"{label}: invalid JSON ({exc})")
        return None
    if not isinstance(data, dict):
        fail(f"{label}: expected JSON object")
        return None
    return data


def _check_rules_purity(data, label: str, fail) -> None:
    forbidden_keys = {"localization", "unit_id", "building_type_id", "mech_type", "source_id"}

    def walk(obj, path_str: str):
        if isinstance(obj, dict):
            for key, value in obj.items():
                if key in forbidden_keys:
                    fail(f"{label}:{path_str}.{key}: forbidden v1/i18n/numeric-ID field in rules/")
                if key == "name":
                    fail(f"{label}:{path_str}.name: display name belongs in assets/i18n/, not rules/")
                walk(value, f"{path_str}.{key}")
        elif isinstance(obj, list):
            for item in obj:
                walk(item, f"{path_str}[]")

    walk(data, "")


def _check_assets(pack_dir: Path, pack_rel: str, manifest: dict, fail) -> None:
    assets_manifest_rel = manifest.get("assets_manifest")
    if assets_manifest_rel is None:
        return
    if not isinstance(assets_manifest_rel, str) or not assets_manifest_rel.strip():
        fail(f"{pack_rel}/pack.json: assets_manifest must be a non-empty relative path string")
        return
    assets_manifest_path = pack_dir / assets_manifest_rel
    assets_manifest = _load_json_object(
        assets_manifest_path, f"{pack_rel}/{assets_manifest_rel}", fail
    )
    if assets_manifest is None:
        return
    if assets_manifest.get("schema_version") != 1:
        fail(
            f"{pack_rel}/{assets_manifest_rel}: schema_version is "
            f"{assets_manifest.get('schema_version')!r}, expected 1"
        )
    i18n_map = assets_manifest.get("i18n")
    if i18n_map is not None:
        if not isinstance(i18n_map, dict):
            fail(f"{pack_rel}/{assets_manifest_rel}: i18n must be a JSON object")
        else:
            manifest_dir = assets_manifest_path.parent
            for locale, rel_path in i18n_map.items():
                if not isinstance(rel_path, str) or not rel_path.strip():
                    fail(f"{pack_rel}/{assets_manifest_rel}: i18n.{locale} must be a relative path")
                    continue
                locale_path = manifest_dir / rel_path
                _load_json_object(
                    locale_path, f"{pack_rel}/assets/{rel_path}", fail
                )


def _check_modpack_v2(
    pack_dir: Path,
    pack_rel: str,
    expected_id: str,
    fail,
    *,
    require_compat: bool,
    forbid_compat: bool,
):
    """Validate a ModPack v2 base pack directory (`pack.json`, `rules/`, `compat/`, `assets/`)."""
    manifest = _load_json_object(pack_dir / "pack.json", f"{pack_rel}/pack.json", fail)
    if manifest is None:
        return None

    if manifest.get("schema_version") != 2:
        fail(f"{pack_rel}/pack.json: schema_version is {manifest.get('schema_version')!r}, expected 2")
    if manifest.get("kind", "pack") != "pack":
        fail(f"{pack_rel}/pack.json: kind is {manifest.get('kind')!r}, expected 'pack'")
    if manifest.get("id") != expected_id:
        fail(f"{pack_rel}/pack.json: id is {manifest.get('id')!r}, expected {expected_id!r}")
    version = manifest.get("version")
    if not isinstance(version, str) or not version.strip():
        fail(f"{pack_rel}/pack.json: missing or empty version")

    for legacy in ("data", "behaviors"):
        if (pack_dir / legacy).exists():
            fail(f"{pack_rel}/{legacy}: obsolete ModPack v1 directory must not exist in v2 pack")

    caps = manifest.get("capabilities", ["builtin_v2"])
    if not isinstance(caps, list) or "builtin_v2" not in caps:
        fail(f"{pack_rel}/pack.json: capabilities must include 'builtin_v2'")
    elif any(cap != "builtin_v2" for cap in caps):
        fail(f"{pack_rel}/pack.json: unsupported capabilities {caps!r}; only 'builtin_v2' is allowed")

    rules_rel = manifest.get("rules_dir", "rules")
    rules_dir = pack_dir / rules_rel
    if not rules_dir.is_dir():
        fail(f"{pack_rel}/{rules_rel}: missing required rules directory")
        return manifest

    # 1. rules/world.json
    world = _load_json_object(rules_dir / "world.json", f"{pack_rel}/{rules_rel}/world.json", fail)
    if world is not None:
        _check_rules_purity(world, f"{pack_rel}/{rules_rel}/world.json", fail)
        for req in (
            "tick_rate",
            "max_fight_ticks",
            "default_research_limit",
            "super_deployment",
            "core_score_rates",
            "ground_fire",
            "experience",
        ):
            if req not in world:
                fail(f"{pack_rel}/{rules_rel}/world.json: missing required field {req!r}")
        for retired in ("tower_slots", "territories", "towers", "tower_levels", "tower_destroyed_buff"):
            if retired in world:
                fail(f"{pack_rel}/{rules_rel}/world.json: retired field {retired!r} must not exist")
        if "build" in world or "schema_version" in world:
            fail(f"{pack_rel}/{rules_rel}/world.json: must not duplicate pack manifest build/schema_version")

    # 2. rules/entities/units/*.json
    units_dir = rules_dir / "entities" / "units"
    unit_files = sorted(units_dir.glob("*.json")) if units_dir.is_dir() else []
    if not unit_files:
        fail(f"{pack_rel}/{rules_rel}/entities/units/: missing unit definition files")
    for uf in unit_files:
        if not SLUG_RE.fullmatch(uf.stem):
            fail(f"{pack_rel}/{rules_rel}/entities/units/{uf.name}: invalid unit slug")
        u_obj = _load_json_object(uf, f"{pack_rel}/{rules_rel}/entities/units/{uf.name}", fail)
        if u_obj is None:
            continue
        _check_rules_purity(u_obj, f"{pack_rel}/{rules_rel}/entities/units/{uf.name}", fail)
        main_weapon = u_obj.get("main_weapon")
        slots = u_obj.get("skill_slots")
        has_main = isinstance(main_weapon, dict)
        has_slot_main = isinstance(slots, dict) and isinstance(slots.get("main"), dict)
        if not has_main and not has_slot_main:
            fail(f"{pack_rel}/{rules_rel}/entities/units/{uf.name}: missing main_weapon or skill_slots.main")
        if has_main and has_slot_main:
            fail(f"{pack_rel}/{rules_rel}/entities/units/{uf.name}: duplicate main weapon in main_weapon and skill_slots")
        weapon_entries = []
        if has_main:
            weapon_entries.append(("main", main_weapon))
        if isinstance(slots, dict):
            for sid, slot in slots.items():
                if isinstance(slot, dict):
                    weapon_entries.append((sid, slot))
        techs = u_obj.get("technologies")
        if isinstance(techs, dict):
            for tid, tech in techs.items():
                if isinstance(tech, dict) and isinstance(tech.get("weapon"), dict):
                    weapon_entries.append((tid, tech["weapon"]))
        for sid, slot in weapon_entries:
            for legacy_k in ("topology", "cadence", "impact", "effects", "initial_state", "overrides", "skill"):
                if legacy_k in slot:
                    fail(
                        f"{pack_rel}/{rules_rel}/entities/units/{uf.name}: "
                        f"slot {sid!r} uses retired legacy field {legacy_k!r}"
                    )
            if slot.get("scheduling") == "join_group":
                for forbidden in ("targets", "timing", "delivery", "damage", "on_hit", "on_cast"):
                    if forbidden in slot:
                        fail(
                            f"{pack_rel}/{rules_rel}/entities/units/{uf.name}: "
                            f"join_group slot {sid!r} must omit {forbidden!r}"
                        )
        if "behaviors" in u_obj:
            fail(f"{pack_rel}/{rules_rel}/entities/units/{uf.name}: legacy unit behaviors[] must not exist")

    if (rules_dir / "modes").exists():
        fail(f"{pack_rel}/{rules_rel}/modes: modes/ belongs at the pack root")
    for retired in ("equipments.json", "specialists.json", "powers.json", "facilities.json"):
        if (rules_dir / "tactics" / retired).exists():
            fail(f"{pack_rel}/{rules_rel}/tactics/{retired}: obsolete; migrate under rules/entities/")

    # 3. rules/entities/structures/*.json (+ optional templates/*.json)
    structures_dir = rules_dir / "entities" / "structures"
    struct_templates: dict[str, dict] = {}
    struct_tpl_dir = structures_dir / "templates"
    if struct_tpl_dir.is_dir():
        for tf in sorted(struct_tpl_dir.glob("*.json")):
            rel = f"{pack_rel}/{rules_rel}/entities/structures/templates/{tf.name}"
            if not SLUG_RE.fullmatch(tf.stem):
                fail(f"{rel}: invalid structure template slug")
            t_obj = _load_json_object(tf, rel, fail)
            if t_obj is not None:
                _check_rules_purity(t_obj, rel, fail)
                if "template" in t_obj:
                    fail(f"{rel}: structure template must not reference another template")
                struct_templates[tf.stem] = t_obj
    struct_files = sorted(structures_dir.glob("*.json")) if structures_dir.is_dir() else []
    struct_by_slug = {}
    for sf in struct_files:
        if not SLUG_RE.fullmatch(sf.stem):
            fail(f"{pack_rel}/{rules_rel}/entities/structures/{sf.name}: invalid structure slug")
        s_obj = _load_json_object(sf, f"{pack_rel}/{rules_rel}/entities/structures/{sf.name}", fail)
        if s_obj is not None:
            _check_rules_purity(s_obj, f"{pack_rel}/{rules_rel}/entities/structures/{sf.name}", fail)
            tpl_name = s_obj.get("template")
            if tpl_name is not None:
                if not isinstance(tpl_name, str) or tpl_name not in struct_templates:
                    fail(f"{pack_rel}/{rules_rel}/entities/structures/{sf.name}: unknown structure template {tpl_name!r}")
                else:
                    merged = dict(struct_templates[tpl_name])
                    merged.update({k: v for k, v in s_obj.items() if k != "template"})
                    s_obj = merged
            if s_obj.get("kind") == "tower":
                levels = s_obj.get("levels")
                if not isinstance(levels, list) or not levels:
                    fail(f"{pack_rel}/{rules_rel}/entities/structures/{sf.name}: tower missing non-empty levels")
                if not isinstance(s_obj.get("destroyed_buff"), dict):
                    fail(f"{pack_rel}/{rules_rel}/entities/structures/{sf.name}: tower missing destroyed_buff")
                for act_slug, act in (s_obj.get("actions") or {}).items():
                    if isinstance(act, dict):
                        for retired in ("fight_visible", "mass_recruit"):
                            if retired in act:
                                fail(
                                    f"{pack_rel}/{rules_rel}/entities/structures/{sf.name}: "
                                    f"action {act_slug!r} uses retired field {retired!r}"
                                )
                for upg_slug, upg in (s_obj.get("upgrades") or {}).items():
                    if isinstance(upg, dict) and "grants_tactic" in upg:
                        fail(
                            f"{pack_rel}/{rules_rel}/entities/structures/{sf.name}: "
                            f"upgrade {upg_slug!r} uses retired field 'grants_tactic'"
                        )
            struct_by_slug[sf.stem] = s_obj

    # 4. rules/entities/contraptions/*.json (optional dir, validate if present)
    contraptions_dir = rules_dir / "entities" / "contraptions"
    if contraptions_dir.is_dir():
        for cf in sorted(contraptions_dir.glob("*.json")):
            if not SLUG_RE.fullmatch(cf.stem):
                fail(f"{pack_rel}/{rules_rel}/entities/contraptions/{cf.name}: invalid contraption slug")
            c_obj = _load_json_object(cf, f"{pack_rel}/{rules_rel}/entities/contraptions/{cf.name}", fail)
            if c_obj is not None:
                _check_rules_purity(c_obj, f"{pack_rel}/{rules_rel}/entities/contraptions/{cf.name}", fail)

    for group in ("equipments", "specialists", "tactics"):
        for path in sorted((rules_dir / "entities" / group).glob("*.json")):
            rel = f"{pack_rel}/{rules_rel}/entities/{group}/{path.name}"
            if not SLUG_RE.fullmatch(path.stem):
                fail(f"{rel}: invalid entity slug")
            item = _load_json_object(path, rel, fail)
            if item is not None:
                _check_rules_purity(item, rel, fail)

    # 6. rules/maps/*.json (+ optional templates/*.json)
    maps_dir = rules_dir / "maps"
    map_templates: dict[str, dict] = {}
    map_tpl_dir = maps_dir / "templates"
    if map_tpl_dir.is_dir():
        for tf in sorted(map_tpl_dir.glob("*.json")):
            rel = f"{pack_rel}/{rules_rel}/maps/templates/{tf.name}"
            if not SLUG_RE.fullmatch(tf.stem):
                fail(f"{rel}: invalid map template slug")
            t_obj = _load_json_object(tf, rel, fail)
            if t_obj is not None:
                _check_rules_purity(t_obj, rel, fail)
                if "template" in t_obj:
                    fail(f"{rel}: map template must not reference another template")
                map_templates[tf.stem] = t_obj
    map_files = sorted(maps_dir.glob("*.json")) if maps_dir.is_dir() else []
    if not map_files:
        fail(f"{pack_rel}/{rules_rel}/maps/: missing map files")
    for mf in map_files:
        if not SLUG_RE.fullmatch(mf.stem):
            fail(f"{pack_rel}/{rules_rel}/maps/{mf.name}: invalid map slug")
        m_obj = _load_json_object(mf, f"{pack_rel}/{rules_rel}/maps/{mf.name}", fail)
        if m_obj is None:
            continue
        _check_rules_purity(m_obj, f"{pack_rel}/{rules_rel}/maps/{mf.name}", fail)
        tpl_name = m_obj.get("template")
        if tpl_name is not None:
            if not isinstance(tpl_name, str) or tpl_name not in map_templates:
                fail(f"{pack_rel}/{rules_rel}/maps/{mf.name}: unknown map template {tpl_name!r}")
                continue
            merged = dict(map_templates[tpl_name])
            merged.update({k: v for k, v in m_obj.items() if k != "template"})
            m_obj = merged
        regions = m_obj.get("regions")
        slots = m_obj.get("slots")
        structures = m_obj.get("structures")
        if not isinstance(regions, dict) or not regions:
            fail(f"{pack_rel}/{rules_rel}/maps/{mf.name}: missing non-empty regions")
        if not isinstance(slots, dict) or not slots:
            fail(f"{pack_rel}/{rules_rel}/maps/{mf.name}: missing non-empty slots")
        if isinstance(structures, dict):
            for sid, placed in structures.items():
                stype = placed.get("type") if isinstance(placed, dict) else None
                if stype not in struct_by_slug or struct_by_slug[stype].get("kind") != "tower":
                    fail(
                        f"{pack_rel}/{rules_rel}/maps/{mf.name}: structure {sid!r} "
                        f"type {stype!r} missing or not kind='tower'"
                    )
        for idx, crystal in enumerate(m_obj.get("crystals", [])):
            if not isinstance(crystal.get("x"), int) or not isinstance(crystal.get("y"), int):
                fail(f"{pack_rel}/{rules_rel}/maps/{mf.name}: crystals[{idx}] x/y must be integer meters")

    # 7. modes/<mode>/{mode,economy,opening,reinforcements}.json
    modes_dir = pack_dir / "modes"
    if modes_dir.is_dir():
        for mode_sub in sorted(p for p in modes_dir.iterdir() if p.is_dir()):
            if not SLUG_RE.fullmatch(mode_sub.name):
                fail(f"{pack_rel}/modes/{mode_sub.name}: invalid mode slug")
            for name in MODE_FILES:
                m_obj = _load_json_object(
                    mode_sub / name,
                    f"{pack_rel}/modes/{mode_sub.name}/{name}",
                    fail,
                )
                if m_obj is not None:
                    _check_rules_purity(
                        m_obj,
                        f"{pack_rel}/modes/{mode_sub.name}/{name}",
                        fail,
                    )
                    if name == "mode.json" and m_obj.get("driver") != "standard":
                        fail(
                            f"{pack_rel}/modes/{mode_sub.name}/mode.json: "
                            f"unsupported driver {m_obj.get('driver')!r}; expected 'standard'"
                        )

    # 8. Optional compile-time typed behavior templates (`rules/behaviors/*.json`),
    #    discriminated by `kind: "skill"` (default) vs `kind: "movement"`.
    beh_dir = rules_dir / "behaviors"
    if beh_dir.exists():
        if not beh_dir.is_dir():
            fail(f"{pack_rel}/{rules_rel}/behaviors: expected directory")
        else:
            for sub in sorted(p for p in beh_dir.iterdir() if p.is_dir()):
                fail(
                    f"{pack_rel}/{rules_rel}/behaviors/{sub.name}: "
                    "unexpected subdirectory (nested directories are not supported)"
                )
            allowed_skill_keys = {
                "kind",
                "params",
                "initial",
                "emp_policy",
                "start_phase",
                "states",
                "transitions",
            }
            allowed_skill_param_types = {
                "meters",
                "seconds",
                "rate",
                "integer",
                "integer_curve",
                "boolean",
            }
            allowed_emp_policies = {"suspend", "reset", "explicit"}
            allowed_start_phases = {"early", "post_presearch"}
            allowed_move_keys = {
                "kind",
                "params",
                "initial",
                "states",
                "transitions",
                "exposed_actions",
                "arrival",
                "combat",
            }
            allowed_move_param_types = {"meters", "seconds", "integer", "boolean"}
            for bf in sorted(beh_dir.glob("*.json")):
                label = f"{pack_rel}/{rules_rel}/behaviors/{bf.name}"
                if not SLUG_RE.fullmatch(bf.stem):
                    fail(f"{label}: invalid behavior template slug")
                b_obj = _load_json_object(bf, label, fail)
                if b_obj is None:
                    continue
                _check_rules_purity(b_obj, label, fail)
                tpl_kind = b_obj.get("kind", "skill")
                if tpl_kind == "skill":
                    extra = set(b_obj.keys()) - allowed_skill_keys
                    if extra:
                        fail(f"{label}: unexpected top-level keys {sorted(extra)!r}")
                    params = b_obj.get("params", {})
                    if not isinstance(params, dict):
                        fail(f"{label}: params must be a JSON object")
                    else:
                        for pname, ptype in params.items():
                            if not SLUG_RE.fullmatch(pname):
                                fail(f"{label}: invalid parameter name {pname!r}")
                            if ptype not in allowed_skill_param_types:
                                fail(
                                    f"{label}: invalid parameter type {ptype!r} for {pname!r}; "
                                    f"expected one of {sorted(allowed_skill_param_types)}"
                                )
                    emp_policy = b_obj.get("emp_policy", "suspend")
                    if emp_policy not in allowed_emp_policies:
                        fail(f"{label}: invalid emp_policy {emp_policy!r}")
                    start_phase = b_obj.get("start_phase", "post_presearch")
                    if start_phase not in allowed_start_phases:
                        fail(f"{label}: invalid start_phase {start_phase!r}")
                    states = b_obj.get("states")
                    if not isinstance(states, dict) or not states:
                        fail(f"{label}: states must be a non-empty JSON object")
                    else:
                        initial = b_obj.get("initial")
                        if not isinstance(initial, str) or initial not in states:
                            fail(f"{label}: initial state {initial!r} not declared in states")
                    transitions = b_obj.get("transitions", [])
                    if not isinstance(transitions, list):
                        fail(f"{label}: transitions must be a JSON array")
                elif tpl_kind == "movement":
                    extra = set(b_obj.keys()) - allowed_move_keys
                    if extra:
                        fail(f"{label}: unexpected top-level keys {sorted(extra)!r}")
                    params = b_obj.get("params", {})
                    if not isinstance(params, dict):
                        fail(f"{label}: params must be a JSON object")
                    else:
                        for pname, ptype in params.items():
                            if not SLUG_RE.fullmatch(pname):
                                fail(f"{label}: invalid parameter name {pname!r}")
                            if ptype not in allowed_move_param_types:
                                fail(
                                    f"{label}: invalid movement parameter type {ptype!r} for {pname!r}; "
                                    f"expected one of {sorted(allowed_move_param_types)}"
                                )
                    states = b_obj.get("states")
                    if not isinstance(states, dict) or not states:
                        fail(f"{label}: movement states must be a non-empty JSON object")
                    else:
                        initial = b_obj.get("initial")
                        if not isinstance(initial, str) or initial not in states:
                            fail(
                                f"{label}: movement initial state {initial!r} not declared in states"
                            )
                    transitions = b_obj.get("transitions", [])
                    if not isinstance(transitions, list):
                        fail(f"{label}: movement transitions must be a JSON array")
                else:
                    fail(
                        f"{label}: invalid behavior template kind {tpl_kind!r}; "
                        "expected 'skill' or 'movement'"
                    )

    # 9. compat/
    compat_dir = pack_dir / manifest.get("compat_dir", "compat")
    if forbid_compat and (compat_dir.exists() or "compat_dir" in manifest):
        fail(f"{pack_rel}: synthetic zero-ID pack must not declare compat/ directory")
    if require_compat:
        if not compat_dir.is_dir():
            fail(f"{pack_rel}/compat/: missing required compat directory")
        else:
            if (compat_dir / "retired.json").exists():
                fail(f"{pack_rel}/compat/retired.json: obsolete v1 file (moved into reinforcements.json)")
            for cname in COMPAT_V2_FILES:
                _load_json_object(compat_dir / cname, f"{pack_rel}/compat/{cname}", fail)

    # 10. assets/
    _check_assets(pack_dir, pack_rel, manifest, fail)
    return manifest


def check_mechabellum_pack(fail, root=REPO, skipped=None):
    """Verify packs/mechabellum/ ModPack v2 structure & alignment to GAME_VERSION."""
    mech_dir = root / "packs" / "mechabellum"
    if not (mech_dir.is_dir() and (root / "GAME_VERSION").is_file()):
        if skipped is not None:
            skipped.append("mechabellum-pack")
        return

    version = (root / "GAME_VERSION").read_text(encoding="utf-8").strip()
    manifest = _check_modpack_v2(
        mech_dir,
        "packs/mechabellum",
        "mechabellum",
        fail,
        require_compat=True,
        forbid_compat=False,
    )
    if manifest is None:
        return

    if manifest.get("version") != version:
        fail(
            f"packs/mechabellum/pack.json: version is {manifest.get('version')!r}, "
            f"expected GAME_VERSION {version!r}"
        )
    if manifest.get("compat_build", manifest.get("version")) != version:
        fail(
            f"packs/mechabellum/pack.json: compat_build does not match GAME_VERSION {version!r}"
        )


def main(argv=None):
    parser = argparse.ArgumentParser(description="Check repository documentation and pack invariants.")
    parser.add_argument("--root", type=Path, default=REPO, help="repository root directory")
    args = parser.parse_args(argv)
    root = args.root.resolve()

    problems = []
    skipped = []
    paths = tracked_markdown(root)
    check_links(paths, problems.append, root)
    check_readme_naming(problems.append, root)
    check_repeated_paragraphs(paths, problems.append, root)
    check_version_pins(problems.append, root)
    check_mechabellum_pack(problems.append, root, skipped)

    for problem in problems:
        print(f"error: {problem}", file=sys.stderr)
    if skipped:
        print(
            f"{len(paths)} markdown files checked "
            f"({len(skipped)} optional commercial check(s) skipped: {', '.join(skipped)})"
        )
    else:
        print(f"{len(paths)} markdown files checked")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
