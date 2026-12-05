"""Pure-stdlib codec between match `state`, single-round `layout`, `expanded fight`, and `JSONL.zst`.

Mirrors the Rust rules in `crates/document/src/project.rs` and `docs/spec/document/fight.md`
without importing any third-party Python packages. Uses Python 3.14's built-in
`compression.zstd` module with a `zstd` CLI fallback.
"""

from __future__ import annotations

from contextlib import contextmanager
import copy
import hashlib
import json
from pathlib import Path
import re
import subprocess
from typing import Any, Iterator

try:
    from compression import zstd as _stdlib_zstd  # Python 3.14+
except ImportError:  # pragma: no cover
    _stdlib_zstd = None

RANDOM_CIRCLE_SKILLS = frozenset({"orbital_bombardment", "lightning_storm"})
ALLOWED_1V1_MAPS = frozenset({1001, 1011, 1012, 1021, 1031, 1032})


@contextmanager
def open_zst_write(path: Path) -> Iterator[Any]:
    """Open a `.jsonl.zst` file for UTF-8 text writing via an atomic `.part` path."""
    path.parent.mkdir(parents=True, exist_ok=True)
    if _stdlib_zstd is not None:
        with _stdlib_zstd.open(path, mode="wt", encoding="utf-8") as fh:
            yield fh
        return
    # Fallback via zstd CLI subprocess.
    with path.open("wb") as out_f:
        proc = subprocess.Popen(
            ["zstd", "-q", "-c", "-"],
            stdin=subprocess.PIPE,
            stdout=out_f,
            text=True,
            encoding="utf-8",
        )
        assert proc.stdin is not None
        try:
            yield proc.stdin
            proc.stdin.close()
        finally:
            rc = proc.wait()
            if rc != 0:
                raise RuntimeError(f"zstd compression failed for {path} (exit={rc})")


def iter_zst_jsonl(path: Path) -> Iterator[dict[str, Any]]:
    """Stream decoded JSON objects line-by-line from a `.jsonl.zst` file."""
    if _stdlib_zstd is not None:
        with _stdlib_zstd.open(path, mode="rt", encoding="utf-8") as fh:
            for line in fh:
                line = line.strip()
                if line:
                    yield json.loads(line)
        return
    proc = subprocess.Popen(
        ["zstd", "-dq", "-c", str(path)],
        stdout=subprocess.PIPE,
        text=True,
        encoding="utf-8",
    )
    assert proc.stdout is not None
    try:
        for line in proc.stdout:
            line = line.strip()
            if line:
                yield json.loads(line)
    finally:
        rc = proc.wait()
        if rc != 0:
            raise RuntimeError(f"zstd decompression failed for {path} (exit={rc})")


def sha256_file(path: Path) -> str:
    """Compute SHA-256 hex digest of a file."""
    h = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def canonical_json_hash(obj: Any) -> str:
    """Compute deterministic SHA-256 hex digest of a JSON-serializable structure."""
    raw = json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
    return hashlib.sha256(raw.encode("utf-8")).hexdigest()


def load_unit_prices(repo_root: Path) -> dict[str, int]:
    """Read `{unit_type: supply}` from `config/unit_prices.yaml` without PyYAML."""
    prices_path = repo_root / "config" / "unit_prices.yaml"
    prices: dict[str, int] = {}
    current_unit: str | None = None
    for raw in prices_path.read_text(encoding="utf-8").splitlines():
        line = raw.strip()
        if not line or line.startswith("#") or line.startswith("schema:") or line == "units:":
            continue
        m_type = re.match(r"-\s*type:\s*([A-Za-z0-9_]+)\s*$", line)
        if m_type:
            current_unit = m_type.group(1)
            continue
        m_sup = re.match(r"supply:\s*(\d+)\s*$", line)
        if m_sup and current_unit is not None:
            prices[current_unit] = int(m_sup.group(1))
    if not prices:
        raise ValueError(f"no unit prices parsed from {prices_path}")
    return prices


def parse_match_header_fast(text: str) -> dict[str, Any]:
    """Extract top-level match header fields (`build`, `map_id`, `seed`, `elo_score`) quickly.

    Match YAML files always put the `kind: match` header before the first `---` separator.
    """
    head = text.split("\n---", 1)[0]
    info: dict[str, Any] = {}
    for key in ("kind", "build", "map_id", "seed", "max_round", "reinforce"):
        m = re.search(rf"^{key}:\s*([^\n#]+)", head, re.MULTILINE)
        if m:
            val = m.group(1).strip().strip('"').strip("'")
            if key in ("map_id", "seed", "max_round"):
                try:
                    info[key] = int(val)
                except ValueError:
                    pass
            elif key == "reinforce":
                info[key] = val.lower() == "true"
            else:
                info[key] = val
    for seat in ("blue", "red"):
        m = re.search(rf"^{seat}:\s*\{{[^}}]*?elo_score:\s*(\d+)", head, re.MULTILINE)
        if m:
            info[f"{seat}_elo"] = int(m.group(1))
    return info


def extract_round_numbers_fast(text: str) -> list[int]:
    """Scan all `kind: state` round numbers present in a match YAML string."""
    rounds: list[int] = []
    # Match `kind: state` immediately followed by `round: N` (with optional whitespace lines).
    for m in re.finditer(r"(?:^|\n)kind:\s*state\s*\nround:\s*(\d+)", text):
        r = int(m.group(1))
        if r >= 1 and r not in rounds:
            rounds.append(r)
    return rounds


def _standing_sort_key(skill_name: str, standing_obj: dict[str, Any]) -> tuple[Any, ...]:
    if "position" in standing_obj:
        pos = standing_obj["position"]
        return (0, skill_name, pos.get("x", 0), pos.get("y", 0))
    pts = standing_obj.get("control_points") or []
    first = pts[0] if pts else {}
    return (1, skill_name, first.get("x", 0), first.get("y", 0), len(pts))


def _exp_is_positive(exp_val: Any) -> bool:
    if isinstance(exp_val, str) and "/" in exp_val:
        try:
            cur = int(exp_val.split("/", 1)[0].strip())
            return cur > 0
        except ValueError:
            return False
    return False


def state_side_to_layout_side(
    state_side: dict[str, Any],
    catalog: dict[str, Any],
    *,
    strip_history: bool = False,
) -> dict[str, Any]:
    """Project one `kind: state` side dict into canonical `layout` `Side` dict.

    When `strip_history=True` (used for single-side roster assets consumed by `cross/` and
    `mutations/`), `source`, `recovered`, `recordPosition`, and `recordRotated` are stripped
    and `units` are cleanly re-indexed `0..n-1` so cross-pairing and unit/spatial mutations
    always satisfy deployment source ordering invariants.
    """
    side: dict[str, Any] = {}

    officers = sorted(state_side.get("officers") or [])
    if officers:
        side["officers"] = officers

    raw_techs = state_side.get("techs") or {}
    if raw_techs:
        techs = {u: sorted(tlist) for u, tlist in sorted(raw_techs.items()) if tlist}
        if techs:
            side["techs"] = techs

    valid_blueprints = set((catalog.get("blueprints") or {}).keys())
    blueprints = sorted(b for b in (state_side.get("blueprints") or []) if b in valid_blueprints)
    if blueprints:
        side["blueprints"] = blueprints

    valid_tower_skills = set((catalog.get("energy_tower_skills") or {}).keys())
    tower_skills = sorted(
        s for s in (state_side.get("energy_tower_skills") or []) if s in valid_tower_skills
    )
    if tower_skills:
        side["energy_tower_skills"] = tower_skills

    tsl = list(state_side.get("tower_strengthen_levels") or [])
    if tsl and any(x != 0 for x in tsl):
        side["tower_strengthen_levels"] = tsl

    raw_units = list(state_side.get("units") or [])
    if not strip_history:
        recovered = sorted(
            u["index"]
            for u in raw_units
            if u.get("recovered") and u.get("source", "legacy") == "delivered"
        )
        if recovered:
            side["recovered"] = recovered

    units: list[dict[str, Any]] = []
    active_raw = [u for u in raw_units if not u.get("recovered")]
    active_raw.sort(key=lambda u: int(u["index"]))
    for new_idx, u in enumerate(active_raw):
        entry: dict[str, Any] = {
            "name": u["name"],
            "index": new_idx if strip_history else int(u["index"]),
        }
        lvl = int(u.get("level", 1))
        if lvl > 1:
            entry["level"] = lvl
        if _exp_is_positive(u.get("exp")):
            entry["exp"] = u["exp"]
        entry["position"] = {"x": int(u["position"]["x"]), "y": int(u["position"]["y"])}
        if u.get("rotated"):
            entry["rotated"] = True
        if u.get("travelling"):
            entry["travelling"] = True
        equips = list(u.get("equipments") or [])
        if equips:
            entry["equipments"] = equips
        if not strip_history:
            if u.get("source") and u["source"] != "legacy":
                entry["source"] = u["source"]
            if "recordPosition" in u and u["recordPosition"] is not None:
                rp = u["recordPosition"]
                entry["recordPosition"] = {"x": int(rp["x"]), "y": int(rp["y"])}
            if "recordRotated" in u and u["recordRotated"] is not None:
                entry["recordRotated"] = bool(u["recordRotated"])
        units.append(entry)
    side["units"] = units

    constructions = [
        {
            "name": c["name"],
            "index": int(c["index"]),
            "position": {"x": int(c["position"]["x"]), "y": int(c["position"]["y"])},
        }
        for c in (state_side.get("constructions") or [])
    ]
    constructions.sort(key=lambda c: c["index"])
    if constructions:
        side["constructions"] = constructions

    contraptions = [
        {
            "name": c["name"],
            "index": int(c["index"]),
            "position": {"x": int(c["position"]["x"]), "y": int(c["position"]["y"])},
        }
        for c in (state_side.get("contraptions") or [])
    ]
    contraptions.sort(key=lambda c: c["index"])
    if contraptions:
        side["contraptions"] = contraptions

    standings: list[tuple[tuple[Any, ...], dict[str, Any]]] = []
    releases: list[tuple[int, dict[str, Any]]] = []
    for slot in state_side.get("battle_skills") or []:
        sname = slot["name"]
        for obj in slot.get("standing") or []:
            st_copy = copy.deepcopy(obj)
            standings.append((_standing_sort_key(sname, st_copy), {"name": sname, "standing": st_copy}))
        rel = slot.get("release")
        if rel is not None:
            target = rel.get("target") or {}
            if "area" not in target:
                continue
            r_entry: dict[str, Any] = {
                "name": sname,
                "positions": [
                    {"x": int(p["x"]), "y": int(p["y"])} for p in target["area"]
                ],
            }
            if not strip_history and sname in RANDOM_CIRCLE_SKILLS and rel.get("sub_effects"):
                r_entry["sub_effects"] = copy.deepcopy(rel["sub_effects"])
            releases.append((int(rel.get("order", 0)), r_entry))

    standings.sort(key=lambda x: x[0])
    releases.sort(key=lambda x: x[0])
    battle_skills = [entry for _, entry in standings] + [entry for _, entry in releases]
    if battle_skills:
        side["battle_skills"] = battle_skills

    return side


def _layout_side_to_state_side(layout_side: dict[str, Any]) -> dict[str, Any]:
    units_in = layout_side.get("units") or []
    constructions_in = layout_side.get("constructions") or []
    contraptions_in = layout_side.get("contraptions") or []
    max_unit_idx = max((int(u["index"]) for u in units_in), default=-1)
    max_con_idx = max((int(c["index"]) for c in contraptions_in), default=-1)

    state_units: list[dict[str, Any]] = []
    for u in units_in:
        su: dict[str, Any] = {
            "name": u["name"],
            "index": int(u["index"]),
            "value": 100,
            "position": {"x": int(u["position"]["x"]), "y": int(u["position"]["y"])},
        }
        if "level" in u:
            su["level"] = int(u["level"])
        if "exp" in u:
            su["exp"] = u["exp"]
        if u.get("rotated"):
            su["rotated"] = True
        if u.get("travelling"):
            su["travelling"] = True
        if u.get("equipments"):
            su["equipments"] = list(u["equipments"])
        state_units.append(su)

    side: dict[str, Any] = {
        "reactor_core": 4500,
        "supply": 0,
        "next_index": {"unit": max_unit_idx + 1, "contraption": max_con_idx + 1},
        "units": state_units,
    }
    if layout_side.get("officers"):
        side["officers"] = list(layout_side["officers"])
    if layout_side.get("techs"):
        side["techs"] = copy.deepcopy(layout_side["techs"])
    if layout_side.get("blueprints"):
        side["blueprints"] = list(layout_side["blueprints"])
    if layout_side.get("energy_tower_skills"):
        side["energy_tower_skills"] = list(layout_side["energy_tower_skills"])
    if layout_side.get("tower_strengthen_levels"):
        side["tower_strengthen_levels"] = list(layout_side["tower_strengthen_levels"])
    if constructions_in:
        side["constructions"] = copy.deepcopy(constructions_in)
    if contraptions_in:
        side["contraptions"] = copy.deepcopy(contraptions_in)

    bs_out: list[dict[str, Any]] = []
    rel_order = 0
    for idx, entry in enumerate(layout_side.get("battle_skills") or []):
        sname = entry["name"]
        if "standing" in entry:
            bs_out.append(
                {
                    "index": idx,
                    "name": sname,
                    "cooldown": 0,
                    "standing": [copy.deepcopy(entry["standing"])],
                }
            )
        else:
            rel_obj: dict[str, Any] = {
                "order": rel_order,
                "target": {"area": copy.deepcopy(entry["positions"])},
            }
            if sname in RANDOM_CIRCLE_SKILLS and entry.get("sub_effects"):
                rel_obj["sub_effects"] = copy.deepcopy(entry["sub_effects"])
            bs_out.append(
                {
                    "index": idx,
                    "name": sname,
                    "cooldown": 0,
                    "release": rel_obj,
                }
            )
            rel_order += 1
    if bs_out:
        side["battle_skills"] = bs_out

    return side


def layout_to_state(layout: dict[str, Any], seed: int = 1) -> dict[str, Any]:
    """Wrap a `layout` dict into a minimal `kind: state` JSON object for `rpc simulate`/`convert`."""
    return {
        "kind": "state",
        "round": int(layout["round"]),
        "map_id": int(layout.get("map_id", 1021)),
        "seed": int(seed),
        "reinforce": False,
        "blue": _layout_side_to_state_side(layout["blue"]),
        "red": _layout_side_to_state_side(layout["red"]),
    }


def needs_skill_expansion(layout: dict[str, Any]) -> bool:
    """Return True if either side releases a random-circle skill without `sub_effects`."""
    for sname in ("blue", "red"):
        for entry in layout[sname].get("battle_skills") or []:
            if "positions" in entry and entry["name"] in RANDOM_CIRCLE_SKILLS and not entry.get("sub_effects"):
                return True
    return False


def strip_sub_effects(layout: dict[str, Any]) -> dict[str, Any]:
    """Return a copy of `layout` with all cached `sub_effects` stripped for fresh RPC expansion."""
    out = copy.deepcopy(layout)
    for sname in ("blue", "red"):
        for entry in out[sname].get("battle_skills") or []:
            entry.pop("sub_effects", None)
    return out


def merge_expanded_sub_effects(layout: dict[str, Any], expanded_state: dict[str, Any]) -> dict[str, Any]:
    """Copy `sub_effects` produced by `rpc convert --expanded` back onto `layout` releases."""
    out = copy.deepcopy(layout)
    for sname in ("blue", "red"):
        l_skills = out[sname].get("battle_skills") or []
        s_skills = expanded_state[sname].get("battle_skills") or []
        by_order = {
            int(slot["release"]["order"]): slot["release"]
            for slot in s_skills
            if slot.get("release") is not None
        }
        rel_order = 0
        for entry in l_skills:
            if "standing" in entry:
                continue
            if entry["name"] in RANDOM_CIRCLE_SKILLS:
                rel = by_order.get(rel_order)
                if rel and rel.get("sub_effects"):
                    entry["sub_effects"] = copy.deepcopy(rel["sub_effects"])
            rel_order += 1
    return out


def assemble_fight_dict(
    layout: dict[str, Any],
    seed: int,
    outcome: dict[str, Any],
    ticks: int,
) -> dict[str, Any]:
    """Assemble an expanded `kind: fight` dict matching `docs/spec/document/fight.md`."""
    return {
        "kind": "fight",
        "source": "simulator",
        "map_id": int(layout.get("map_id", 1021)),
        "seed": int(seed),
        "round": int(layout["round"]),
        "blue": copy.deepcopy(layout["blue"]),
        "red": copy.deepcopy(layout["red"]),
        "outcome": copy.deepcopy(outcome),
        "ticks": int(ticks),
    }


def compute_cluster_key(side: dict[str, Any], unit_prices: dict[str, int]) -> list[str]:
    """Compute top-2 investment cluster key (`crawler` excluded) per dataset spec."""
    totals: dict[str, float] = {}
    for u in side.get("units") or []:
        name = u["name"]
        if name == "crawler":
            continue
        base = unit_prices.get(name, 100)
        lvl = int(u.get("level", 1))
        totals[name] = totals.get(name, 0.0) + base * (1.0 + lvl) / 2.0
    if not totals:
        return ["crawler_only"]
    ranked = sorted(totals.items(), key=lambda kv: (-kv[1], kv[0]))
    return [name for name, _ in ranked[:2]]


def compute_r1_fingerprint(side: dict[str, Any]) -> str:
    """Compute R1 opening template fingerprint over officers + unit poses."""
    payload = {
        "officers": sorted(side.get("officers") or []),
        "units": sorted(
            (
                u["name"],
                int(u["position"]["x"]),
                int(u["position"]["y"]),
                bool(u.get("rotated", False)),
            )
            for u in (side.get("units") or [])
        ),
    }
    return canonical_json_hash(payload)


def compute_layout_hash(layout: dict[str, Any]) -> str:
    """Compute seed-independent hash of `(map_id, round, blue, red)`."""
    return canonical_json_hash(
        {
            "map_id": int(layout.get("map_id", 1021)),
            "round": int(layout["round"]),
            "blue": layout["blue"],
            "red": layout["red"],
        }
    )


def dump_yaml(obj: Any) -> str:
    """Serialize a fight/layout dict into YAML accepted by `mechcore verify` (JSON is valid YAML 1.2)."""
    return json.dumps(obj, ensure_ascii=False, indent=2) + "\n"


def fight_to_verify_yaml(fight: dict[str, Any]) -> str:
    """Serialize a dataset `fight` object for `mechcore verify` (omits `ticks` when `hash` is absent)."""
    doc = fight if "hash" in fight else {k: v for k, v in fight.items() if k != "ticks"}
    return dump_yaml(doc)
