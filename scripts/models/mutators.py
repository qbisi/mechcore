"""Catalog-driven 2D AABB geometry engine, 5 thematic mutators, and physical probes.

All static entity footprints, tower positions, skill geometries, and legal
technologies are read exclusively from exported `catalog.json` (never from
repository `config/` files). Only side `blue` is mutated while `red` is held
fixed so counterfactual groups isolate single-step causal effects.
"""

from __future__ import annotations

import copy
import math
import random
from typing import Any

# Standard 1v1 map territory rectangles in side-local coordinates.
MAIN_REGION = (-300, 300, -310, -10)
LEFT_FLANK = (-360, -300, 10, 310)
RIGHT_FLANK = (300, 360, 10, 310)
BOARD_X = (-360, 360)
BOARD_Y = (-310, 310)


def is_flank_pos(x: int, y: int) -> bool:
    """Return True if local `(x, y)` lies in either side flank."""
    return (x < -300 or x > 300) and (10 <= y <= 310)


def effective_span(width: int, depth: int, rotated: bool, x: int, y: int) -> tuple[int, int]:
    """Compute effective world `(w, d)` applying `rotated ^ is_flank`."""
    swap = bool(rotated) ^ is_flank_pos(x, y)
    return (depth, width) if swap else (width, depth)


def snap_to_grid(x: int, y: int, eff_w: int, eff_d: int) -> tuple[int, int]:
    """Snap center `(x, y)` to the native 10m grid parity implied by `(eff_w, eff_d)`."""
    ox = 5 if ((eff_w // 10) % 2 == 1) else 0
    oy = 5 if ((eff_d // 10) % 2 == 1) else 0
    sx = round((x - ox) / 10.0) * 10 + ox
    sy = round((y - oy) / 10.0) * 10 + oy
    return int(sx), int(sy)


def box_inside_region(x: int, y: int, eff_w: int, eff_d: int, *, allow_flank: bool = True) -> bool:
    """Check whether centered box `(x, y, eff_w, eff_d)` fits cleanly inside a territory region."""
    hw, hd = eff_w / 2.0, eff_d / 2.0
    x0, x1 = x - hw, x + hw
    y0, y1 = y - hd, y + hd
    if MAIN_REGION[0] <= x0 and x1 <= MAIN_REGION[1] and MAIN_REGION[2] <= y0 and y1 <= MAIN_REGION[3]:
        return True
    if not allow_flank:
        return False
    for rx0, rx1, ry0, ry1 in (LEFT_FLANK, RIGHT_FLANK):
        if rx0 <= x0 and x1 <= rx1 and ry0 <= y0 and y1 <= ry1:
            return True
    return False


def aabb_overlap(a: tuple[float, float, float, float], b: tuple[float, float, float, float]) -> bool:
    """Strict interior overlap check between two `(x, y, w, d)` boxes (touching edges allowed)."""
    ax, ay, aw, ad = a
    bx, by, bw, bd = b
    return abs(ax - bx) < (aw + bw) / 2.0 - 1e-6 and abs(ay - by) < (ad + bd) / 2.0 - 1e-6


def _side_occupants(
    side: dict[str, Any],
    catalog: dict[str, Any],
    *,
    skip_unit_idx: int | None = None,
    skip_unit_indices: set[int] | None = None,
    skip_construction_idx: int | None = None,
    skip_contraption_idx: int | None = None,
) -> list[tuple[float, float, float, float]]:
    boxes: list[tuple[float, float, float, float]] = []
    skipped_units = set(skip_unit_indices or ())
    if skip_unit_idx is not None:
        skipped_units.add(skip_unit_idx)
    tower_spec = catalog["tower"]
    tw = float(tower_spec["footprint"]["width"])
    td = float(tower_spec["footprint"]["depth"])
    for tpos in tower_spec["positions"]:
        p = tpos["position"]
        boxes.append((float(p["x"]), float(p["y"]), tw, td))

    units_cat = catalog["units"]
    for u in side.get("units") or []:
        if int(u["index"]) in skipped_units:
            continue
        fp = units_cat[u["name"]]["footprint"]
        px, py = int(u["position"]["x"]), int(u["position"]["y"])
        ew, ed = effective_span(int(fp["width"]), int(fp["depth"]), bool(u.get("rotated")), px, py)
        boxes.append((float(px), float(py), float(ew), float(ed)))

    cons_cat = catalog["constructions"]
    for c in side.get("constructions") or []:
        if skip_construction_idx is not None and int(c["index"]) == skip_construction_idx:
            continue
        fp = cons_cat[c["name"]]["footprint"]
        px, py = float(c["position"]["x"]), float(c["position"]["y"])
        boxes.append((px, py, float(fp["width"]), float(fp["depth"])))

    inter_fp = catalog["contraptions"]["interceptor"]["footprint"]
    for c in side.get("contraptions") or []:
        if skip_contraption_idx is not None and int(c["index"]) == skip_contraption_idx:
            continue
        if c["name"] == "interceptor":
            px, py = float(c["position"]["x"]), float(c["position"]["y"])
            boxes.append((px, py, float(inter_fp["width"]), float(inter_fp["depth"])))
    return boxes


def _can_place_box(
    x: int,
    y: int,
    w: int,
    d: int,
    rotated: bool,
    side: dict[str, Any],
    catalog: dict[str, Any],
    *,
    allow_flank: bool = True,
    skip_unit_idx: int | None = None,
    skip_construction_idx: int | None = None,
    skip_contraption_idx: int | None = None,
) -> tuple[int, int] | None:
    ew, ed = effective_span(w, d, rotated, x, y)
    sx, sy = snap_to_grid(x, y, ew, ed)
    ew, ed = effective_span(w, d, rotated, sx, sy)
    sx, sy = snap_to_grid(sx, sy, ew, ed)
    if not box_inside_region(sx, sy, ew, ed, allow_flank=allow_flank):
        return None
    cand = (float(sx), float(sy), float(ew), float(ed))
    for occ in _side_occupants(
        side,
        catalog,
        skip_unit_idx=skip_unit_idx,
        skip_construction_idx=skip_construction_idx,
        skip_contraption_idx=skip_contraption_idx,
    ):
        if aabb_overlap(cand, occ):
            return None
    return (sx, sy)


def _opp_to_blue_coords(pos: dict[str, Any]) -> tuple[int, int]:
    """Convert opponent-local `(x, y)` into blue-local `(x, y)` (`180` deg turn)."""
    return -int(pos["x"]), -int(pos["y"])


def _round_tier_units(catalog: dict[str, Any], round_num: int) -> list[str]:
    """Return deployable unit names appropriate for the round tier (keeping R1 starter pool sane)."""
    deployable = sorted(
        u for u, spec in catalog["units"].items() if spec.get("deployable", True)
    )
    if round_num <= 1:
        # Opening teams come from starter-cost units (200 or 100 supply).
        return [u for u in deployable if catalog["units"][u]["reactor_score"][0] <= 200]
    if round_num <= 3:
        return [u for u in deployable if catalog["units"][u]["reactor_score"][0] <= 400]
    return deployable


def _sample_free_position(
    rng: random.Random,
    w: int,
    d: int,
    rotated: bool,
    side: dict[str, Any],
    catalog: dict[str, Any],
    *,
    allow_flank: bool = False,
    y_bounds: tuple[int, int] = (-280, -30),
    tries: int = 40,
) -> tuple[int, int] | None:
    for _ in range(tries):
        if allow_flank and rng.random() < 0.15:
            x = rng.choice([-330, 330])
            y = rng.randint(30, 280)
        else:
            x = rng.randint(-260, 260)
            y = rng.randint(y_bounds[0], y_bounds[1])
        placed = _can_place_box(x, y, w, d, rotated, side, catalog, allow_flank=allow_flank)
        if placed is not None:
            return placed
    return None


# ---------------------------------------------------------------------------
# Theme 1: spatial (heavy shift, light rotate / travelling / swap)
# ---------------------------------------------------------------------------

def mutate_spatial(
    layout: dict[str, Any],
    catalog: dict[str, Any],
    rng: random.Random,
    **_: Any,
) -> tuple[dict[str, Any], dict[str, Any]] | None:
    blue = layout["blue"]
    units = blue.get("units") or []
    if not units:
        return None
    units_cat = catalog["units"]
    round_num = int(layout["round"])

    for _ in range(25):
        roll = rng.random()
        cand = copy.deepcopy(layout)
        c_blue = cand["blue"]
        c_units = c_blue["units"]

        if roll < 0.75:
            # 10m-grid shift
            u = rng.choice(c_units)
            fp = units_cat[u["name"]]["footprint"]
            w, d = int(fp["width"]), int(fp["depth"])
            rot = bool(u.get("rotated", False))
            dx = rng.choice([-60, -40, -30, -20, -10, 0, 10, 20, 30, 40, 60])
            dy = rng.choice([-60, -40, -30, -20, -10, 0, 10, 20, 30, 40, 60])
            if dx == 0 and dy == 0:
                continue
            nx = int(u["position"]["x"]) + dx
            ny = int(u["position"]["y"]) + dy
            allow_flank = round_num >= 2 and is_flank_pos(int(u["position"]["x"]), int(u["position"]["y"]))
            placed = _can_place_box(
                nx, ny, w, d, rot, c_blue, catalog,
                allow_flank=allow_flank, skip_unit_idx=int(u["index"]),
            )
            if placed is None:
                continue
            old_x, old_y = int(u["position"]["x"]), int(u["position"]["y"])
            u["position"] = {"x": placed[0], "y": placed[1]}
            return cand, {
                "type": "shift_unit",
                "side": "blue",
                "index": int(u["index"]),
                "dx": placed[0] - old_x,
                "dy": placed[1] - old_y,
            }

        if roll < 0.85:
            # Rotate 90 deg
            u = rng.choice(c_units)
            fp = units_cat[u["name"]]["footprint"]
            w, d = int(fp["width"]), int(fp["depth"])
            if w == d:
                continue
            new_rot = not bool(u.get("rotated", False))
            px, py = int(u["position"]["x"]), int(u["position"]["y"])
            old_flank = is_flank_pos(px, py)
            placed = _can_place_box(
                px, py, w, d, new_rot, c_blue, catalog,
                allow_flank=round_num >= 2 and old_flank, skip_unit_idx=int(u["index"]),
            )
            if placed is None or is_flank_pos(placed[0], placed[1]) != old_flank:
                continue
            if new_rot:
                u["rotated"] = True
            else:
                u.pop("rotated", None)
            u["position"] = {"x": placed[0], "y": placed[1]}
            return cand, {
                "type": "rotate_unit",
                "side": "blue",
                "index": int(u["index"]),
                "rotated": new_rot,
            }

        if roll < 0.93 and round_num >= 2:
            # Move unit into or out of flank (`travelling: true` only on flank entry)
            u = rng.choice(c_units)
            fp = units_cat[u["name"]]["footprint"]
            w, d = int(fp["width"]), int(fp["depth"])
            rot = bool(u.get("rotated", False))
            cur_flank = is_flank_pos(int(u["position"]["x"]), int(u["position"]["y"]))
            if cur_flank:
                tx = rng.randint(-260, 260)
                ty = rng.randint(-260, -30)
                allow_flank = False
            else:
                tx = rng.choice([-330, 330])
                ty = rng.randint(40, 260)
                allow_flank = True
            ew, ed = effective_span(w, d, rot, tx, ty)
            sx, sy = snap_to_grid(tx, ty, ew, ed)
            if not box_inside_region(sx, sy, ew, ed, allow_flank=allow_flank):
                continue
            if not cur_flank and not is_flank_pos(sx, sy):
                continue
            if cur_flank and is_flank_pos(sx, sy):
                continue
            box = (float(sx), float(sy), float(ew), float(ed))
            if any(
                aabb_overlap(box, occ)
                for occ in _side_occupants(c_blue, catalog, skip_unit_idx=int(u["index"]))
            ):
                continue
            u["position"] = {"x": sx, "y": sy}
            if cur_flank:
                u.pop("travelling", None)
            else:
                u["travelling"] = True
            return cand, {
                "type": "flank_transfer",
                "side": "blue",
                "index": int(u["index"]),
                "to_flank": not cur_flank,
            }

        if len(c_units) >= 2:
            # Swap two units' positions if both footprints fit cleanly (including constructions & interceptors)
            u1, u2 = rng.sample(c_units, 2)
            p1, p2 = copy.deepcopy(u1["position"]), copy.deepcopy(u2["position"])
            was_flank1 = is_flank_pos(int(p1["x"]), int(p1["y"]))
            was_flank2 = is_flank_pos(int(p2["x"]), int(p2["y"]))
            fp1 = units_cat[u1["name"]]["footprint"]
            fp2 = units_cat[u2["name"]]["footprint"]
            ew1, ed1 = effective_span(int(fp1["width"]), int(fp1["depth"]), bool(u1.get("rotated")), int(p2["x"]), int(p2["y"]))
            ew2, ed2 = effective_span(int(fp2["width"]), int(fp2["depth"]), bool(u2.get("rotated")), int(p1["x"]), int(p1["y"]))
            sx1, sy1 = snap_to_grid(int(p2["x"]), int(p2["y"]), ew1, ed1)
            sx2, sy2 = snap_to_grid(int(p1["x"]), int(p1["y"]), ew2, ed2)
            if not box_inside_region(sx1, sy1, ew1, ed1, allow_flank=round_num >= 2):
                continue
            if not box_inside_region(sx2, sy2, ew2, ed2, allow_flank=round_num >= 2):
                continue
            dest_flank1 = is_flank_pos(sx1, sy1)
            dest_flank2 = is_flank_pos(sx2, sy2)
            if dest_flank1 != was_flank2 or dest_flank2 != was_flank1:
                continue
            b1 = (float(sx1), float(sy1), float(ew1), float(ed1))
            b2 = (float(sx2), float(sy2), float(ew2), float(ed2))
            if aabb_overlap(b1, b2):
                continue
            occs_other = _side_occupants(
                c_blue,
                catalog,
                skip_unit_indices={int(u1["index"]), int(u2["index"])},
            )
            if any(aabb_overlap(b1, o) or aabb_overlap(b2, o) for o in occs_other):
                continue
            u1["position"] = {"x": sx1, "y": sy1}
            u2["position"] = {"x": sx2, "y": sy2}
            if not dest_flank1:
                u1.pop("travelling", None)
            elif not was_flank1 or round_num == 2:
                u1["travelling"] = True
            if not dest_flank2:
                u2.pop("travelling", None)
            elif not was_flank2 or round_num == 2:
                u2["travelling"] = True
            return cand, {
                "type": "swap_units",
                "side": "blue",
                "indices": [int(u1["index"]), int(u2["index"])],
            }

    # Explicit deterministic fallback: find any valid +-10m shift or 90-degree rotation
    for u_idx in range(len(units)):
        cand = copy.deepcopy(layout)
        c_blue = cand["blue"]
        u = c_blue["units"][u_idx]
        fp = units_cat[u["name"]]["footprint"]
        w, d = int(fp["width"]), int(fp["depth"])
        rot = bool(u.get("rotated", False))
        ox, oy = int(u["position"]["x"]), int(u["position"]["y"])
        old_flank = is_flank_pos(ox, oy)
        allow_flank = round_num >= 2 and old_flank
        for dx, dy in ((-10, 0), (10, 0), (0, -10), (0, 10)):
            placed = _can_place_box(
                ox + dx, oy + dy, w, d, rot, c_blue, catalog,
                allow_flank=allow_flank, skip_unit_idx=int(u["index"]),
            )
            if placed is not None and (placed[0] != ox or placed[1] != oy) and is_flank_pos(placed[0], placed[1]) == old_flank:
                u["position"] = {"x": placed[0], "y": placed[1]}
                return cand, {
                    "type": "shift_unit",
                    "side": "blue",
                    "index": int(u["index"]),
                    "dx": placed[0] - ox,
                    "dy": placed[1] - oy,
                    "fallback": True,
                }
        if w != d:
            new_rot = not rot
            placed = _can_place_box(
                ox, oy, w, d, new_rot, c_blue, catalog,
                allow_flank=allow_flank, skip_unit_idx=int(u["index"]),
            )
            if placed is not None and is_flank_pos(placed[0], placed[1]) == old_flank:
                if new_rot:
                    u["rotated"] = True
                else:
                    u.pop("rotated", None)
                u["position"] = {"x": placed[0], "y": placed[1]}
                return cand, {
                    "type": "rotate_unit",
                    "side": "blue",
                    "index": int(u["index"]),
                    "rotated": new_rot,
                    "fallback": True,
                }
    return None


# ---------------------------------------------------------------------------
# Theme 2: unit (add_unit inverse-freq, swap_unit, drop_unit, level ± 1)
# ---------------------------------------------------------------------------

def mutate_unit(
    layout: dict[str, Any],
    catalog: dict[str, Any],
    rng: random.Random,
    *,
    unit_weights: dict[str, float] | None = None,
    **_: Any,
) -> tuple[dict[str, Any], dict[str, Any]] | None:
    blue = layout["blue"]
    units = blue.get("units") or []
    units_cat = catalog["units"]
    round_num = int(layout["round"])
    tier_pool = _round_tier_units(catalog, round_num)

    for _ in range(25):
        roll = rng.random()
        cand = copy.deepcopy(layout)
        c_blue = cand["blue"]
        c_units = c_blue["units"]

        if roll < 0.38 or not c_units:
            # add_unit weighted toward rare units
            weights = [
                (unit_weights.get(name, 1.0) if unit_weights else 1.0) for name in tier_pool
            ]
            name = rng.choices(tier_pool, weights=weights, k=1)[0]
            fp = units_cat[name]["footprint"]
            w, d = int(fp["width"]), int(fp["depth"])
            rot = rng.random() < 0.25
            placed = _sample_free_position(
                rng, w, d, rot, c_blue, catalog, allow_flank=round_num >= 2
            )
            if placed is None:
                continue
            next_idx = max((int(u["index"]) for u in c_units), default=-1) + 1
            lvl = 1 if round_num <= 2 else rng.choice([1, 1, 2])
            new_u: dict[str, Any] = {
                "name": name,
                "index": next_idx,
                "position": {"x": placed[0], "y": placed[1]},
            }
            if lvl > 1:
                new_u["level"] = lvl
            if rot:
                new_u["rotated"] = True
            if is_flank_pos(placed[0], placed[1]):
                new_u["travelling"] = True
            c_units.append(new_u)
            return cand, {
                "type": "add_unit",
                "side": "blue",
                "name": name,
                "level": lvl,
                "index": next_idx,
            }

        if roll < 0.65:
            # swap_unit with compatible-footprint unit type
            u = rng.choice(c_units)
            weights = [
                (unit_weights.get(name, 1.0) if unit_weights else 1.0) for name in tier_pool
            ]
            new_name = rng.choices(tier_pool, weights=weights, k=1)[0]
            if new_name == u["name"]:
                continue
            fp = units_cat[new_name]["footprint"]
            w, d = int(fp["width"]), int(fp["depth"])
            rot = bool(u.get("rotated", False))
            px, py = int(u["position"]["x"]), int(u["position"]["y"])
            was_flank = is_flank_pos(px, py)
            placed = _can_place_box(
                px, py, w, d, rot, c_blue, catalog,
                allow_flank=round_num >= 2 and was_flank, skip_unit_idx=int(u["index"]),
            )
            if placed is None or is_flank_pos(placed[0], placed[1]) != was_flank:
                continue
            old_name = u["name"]
            u["name"] = new_name
            u["position"] = {"x": placed[0], "y": placed[1]}
            if not is_flank_pos(placed[0], placed[1]):
                u.pop("travelling", None)
            elif round_num == 2:
                u["travelling"] = True
            u.pop("exp", None)
            u.pop("equipments", None)
            return cand, {
                "type": "swap_unit",
                "side": "blue",
                "index": int(u["index"]),
                "from": old_name,
                "to": new_name,
            }

        if roll < 0.85:
            # level +- 1
            u = rng.choice(c_units)
            old_lvl = int(u.get("level", 1))
            max_lvl = 2 if round_num == 1 else (4 if round_num <= 3 else 9)
            choices = []
            if old_lvl < max_lvl:
                choices.append(old_lvl + 1)
            if old_lvl > 1:
                choices.append(old_lvl - 1)
            if not choices:
                continue
            new_lvl = rng.choice(choices)
            if new_lvl == 1:
                u.pop("level", None)
            else:
                u["level"] = new_lvl
            u.pop("exp", None)
            return cand, {
                "type": "set_level",
                "side": "blue",
                "index": int(u["index"]),
                "from": old_lvl,
                "to": new_lvl,
            }

        if len(c_units) >= 3 and round_num >= 2:
            # drop_unit
            victim = rng.choice(c_units)
            c_blue["units"] = [u for u in c_units if int(u["index"]) != int(victim["index"])]
            return cand, {
                "type": "drop_unit",
                "side": "blue",
                "name": victim["name"],
                "index": int(victim["index"]),
            }

    # Explicit deterministic fallback: level +/- 1 -> drop_unit -> same-footprint swap_unit
    max_lvl = 2 if round_num == 1 else (4 if round_num <= 3 else 9)
    for u_idx, orig_u in enumerate(units):
        old_lvl = int(orig_u.get("level", 1))
        new_lvl = old_lvl + 1 if old_lvl < max_lvl else (old_lvl - 1 if old_lvl > 1 else None)
        if new_lvl is not None:
            cand = copy.deepcopy(layout)
            u = cand["blue"]["units"][u_idx]
            if new_lvl == 1:
                u.pop("level", None)
            else:
                u["level"] = new_lvl
            u.pop("exp", None)
            return cand, {
                "type": "set_level",
                "side": "blue",
                "index": int(u["index"]),
                "from": old_lvl,
                "to": new_lvl,
                "fallback": True,
            }
    if len(units) >= 3 and round_num >= 2:
        cand = copy.deepcopy(layout)
        victim = cand["blue"]["units"].pop()
        return cand, {
            "type": "drop_unit",
            "side": "blue",
            "name": victim["name"],
            "index": int(victim["index"]),
            "fallback": True,
        }
    for u_idx, orig_u in enumerate(units):
        px, py = int(orig_u["position"]["x"]), int(orig_u["position"]["y"])
        was_flank = is_flank_pos(px, py)
        rot = bool(orig_u.get("rotated", False))
        for new_name in tier_pool:
            if new_name == orig_u["name"]:
                continue
            fp = units_cat[new_name]["footprint"]
            cand = copy.deepcopy(layout)
            c_blue = cand["blue"]
            u = c_blue["units"][u_idx]
            placed = _can_place_box(
                px, py, int(fp["width"]), int(fp["depth"]), rot, c_blue, catalog,
                allow_flank=round_num >= 2 and was_flank, skip_unit_idx=int(u["index"]),
            )
            if placed is not None and is_flank_pos(placed[0], placed[1]) == was_flank:
                old_name = u["name"]
                u["name"] = new_name
                u["position"] = {"x": placed[0], "y": placed[1]}
                if not is_flank_pos(placed[0], placed[1]):
                    u.pop("travelling", None)
                elif round_num == 2:
                    u["travelling"] = True
                u.pop("exp", None)
                u.pop("equipments", None)
                return cand, {
                    "type": "swap_unit",
                    "side": "blue",
                    "index": int(u["index"]),
                    "from": old_name,
                    "to": new_name,
                    "fallback": True,
                }
    return None


# ---------------------------------------------------------------------------
# Theme 3: tech_equip (toggle unit tech <= 4; strictly remove_equipment only!)
# ---------------------------------------------------------------------------

def mutate_tech_equip(
    layout: dict[str, Any],
    catalog: dict[str, Any],
    rng: random.Random,
    **_: Any,
) -> tuple[dict[str, Any], dict[str, Any]] | None:
    blue = layout["blue"]
    units = blue.get("units") or []
    if not units:
        return None
    techs_cat = catalog["technologies"]

    # Gather units wearing equipment for remove_equipment option.
    equipped_units = [u for u in units if u.get("equipments")]

    for _ in range(25):
        cand = copy.deepcopy(layout)
        c_blue = cand["blue"]
        c_techs = c_blue.setdefault("techs", {})

        if equipped_units and rng.random() < 0.25:
            # Spec hard rule: equipment mutation is strictly remove_equipment only.
            target_idx = int(rng.choice(equipped_units)["index"])
            target_u = next(u for u in c_blue["units"] if int(u["index"]) == target_idx)
            eqs = list(target_u.get("equipments") or [])
            if not eqs:
                continue
            removed = rng.choice(eqs)
            eqs.remove(removed)
            if eqs:
                target_u["equipments"] = eqs
            else:
                target_u.pop("equipments", None)
            if not c_techs:
                c_blue.pop("techs", None)
            return cand, {
                "type": "remove_equipment",
                "side": "blue",
                "index": target_idx,
                "equipment": removed,
            }

        on_board_types = sorted({u["name"] for u in c_blue["units"] if u["name"] in techs_cat})
        if not on_board_types:
            continue
        utype = rng.choice(on_board_types)
        avail = sorted(techs_cat[utype].keys())
        cur = list(c_techs.get(utype) or [])

        if cur and (len(cur) >= 4 or (len(cur) < len(avail) and rng.random() < 0.4)):
            # Remove one active technology
            rem = rng.choice(cur)
            cur.remove(rem)
            if cur:
                c_techs[utype] = sorted(cur)
            else:
                c_techs.pop(utype, None)
            if not c_techs:
                c_blue.pop("techs", None)
            return cand, {
                "type": "remove_tech",
                "side": "blue",
                "unit": utype,
                "tech": rem,
            }
        unused = [t for t in avail if t not in cur]
        if unused and len(cur) < 4:
            add_t = rng.choice(unused)
            c_techs[utype] = sorted(cur + [add_t])
            return cand, {
                "type": "add_tech",
                "side": "blue",
                "unit": utype,
                "tech": add_t,
            }

    # Explicit deterministic fallback: scan board unit types for add_tech/remove_tech -> remove_equipment
    on_board_types = sorted({u["name"] for u in units if u["name"] in techs_cat})
    for utype in on_board_types:
        avail = sorted(techs_cat[utype].keys())
        cur = list((blue.get("techs") or {}).get(utype) or [])
        unused = [t for t in avail if t not in cur]
        if unused and len(cur) < 4:
            cand = copy.deepcopy(layout)
            c_techs = cand["blue"].setdefault("techs", {})
            add_t = unused[0]
            c_techs[utype] = sorted(cur + [add_t])
            return cand, {
                "type": "add_tech",
                "side": "blue",
                "unit": utype,
                "tech": add_t,
                "fallback": True,
            }
        if cur:
            cand = copy.deepcopy(layout)
            c_techs = cand["blue"].setdefault("techs", {})
            rem = cur[-1]
            rem_cur = cur[:-1]
            if rem_cur:
                c_techs[utype] = sorted(rem_cur)
            else:
                c_techs.pop(utype, None)
            if not c_techs:
                cand["blue"].pop("techs", None)
            return cand, {
                "type": "remove_tech",
                "side": "blue",
                "unit": utype,
                "tech": rem,
                "fallback": True,
            }
    if equipped_units:
        cand = copy.deepcopy(layout)
        target_idx = int(equipped_units[0]["index"])
        target_u = next(u for u in cand["blue"]["units"] if int(u["index"]) == target_idx)
        eqs = list(target_u.get("equipments") or [])
        removed = eqs.pop()
        if eqs:
            target_u["equipments"] = eqs
        else:
            target_u.pop("equipments", None)
        return cand, {
            "type": "remove_equipment",
            "side": "blue",
            "index": target_idx,
            "equipment": removed,
            "fallback": True,
        }
    return None


# ---------------------------------------------------------------------------
# Theme 4: device_struct (shield, interceptor, missile, wall, turrets)
# ---------------------------------------------------------------------------

def mutate_device_struct(
    layout: dict[str, Any],
    catalog: dict[str, Any],
    rng: random.Random,
    **_: Any,
) -> tuple[dict[str, Any], dict[str, Any]] | None:
    blue = layout["blue"]
    red = layout["red"]
    cons_cat = catalog["constructions"]
    inter_fp = catalog["contraptions"]["interceptor"]["footprint"]

    opp_has_missile = any(c["name"] == "missile" for c in (red.get("contraptions") or []))
    opp_front_units = sorted(
        (red.get("units") or []),
        key=lambda u: int(u["position"]["y"]),
    )

    for _ in range(25):
        cand = copy.deepcopy(layout)
        c_blue = cand["blue"]
        c_contr = c_blue.setdefault("contraptions", [])
        c_cons = c_blue.setdefault("constructions", [])
        roll = rng.random()

        if roll < 0.65:
            # Mutate contraption (add / remove / shift)
            if c_contr and rng.random() < 0.35:
                victim = rng.choice(c_contr)
                c_blue["contraptions"] = [
                    c for c in c_contr if int(c["index"]) != int(victim["index"])
                ]
                if not c_blue["contraptions"]:
                    c_blue.pop("contraptions", None)
                if not c_cons:
                    c_blue.pop("constructions", None)
                return cand, {
                    "type": "remove_contraption",
                    "side": "blue",
                    "name": victim["name"],
                    "index": int(victim["index"]),
                }

            choices = ["shield", "interceptor", "missile"]
            weights = [1.5, 2.5, 1.0] if opp_has_missile else [1.3, 1.0, 1.4]
            kind = rng.choices(choices, weights=weights, k=1)[0]
            next_idx = max((int(c["index"]) for c in c_contr), default=-1) + 1

            if kind == "interceptor":
                placed = _sample_free_position(
                    rng,
                    int(inter_fp["width"]),
                    int(inter_fp["depth"]),
                    False,
                    c_blue,
                    catalog,
                    allow_flank=False,
                    y_bounds=(-240, -50),
                )
                if placed is None:
                    continue
                px, py = placed
            elif kind == "missile":
                # Place near enemy frontline projection to exercise varied targets/statuses.
                if opp_front_units and rng.random() < 0.7:
                    target_u = rng.choice(opp_front_units[:3])
                    ox, oy = _opp_to_blue_coords(target_u["position"])
                    px = max(-280, min(280, ox + rng.randint(-25, 25)))
                    py = max(-260, min(-20, rng.randint(-120, -25)))
                else:
                    px = rng.randint(-260, 260)
                    py = rng.randint(-220, -25)
                px = round(px / 10) * 10
                py = round(py / 10) * 10
            else:
                # `shield` radius-70 must fit strictly inside main region `[-300..300] x [-310..-10]` -> `[-230..230] x [-240..-80]`.
                px = round(rng.randint(-220, 220) / 10) * 10
                py = round(rng.randint(-240, -80) / 10) * 10

            c_contr.append({"name": kind, "index": next_idx, "position": {"x": int(px), "y": int(py)}})
            if not c_cons:
                c_blue.pop("constructions", None)
            return cand, {
                "type": "add_contraption",
                "side": "blue",
                "name": kind,
                "index": next_idx,
            }

        # Mutate construction (`defensive_wall`, `anti_armor_turret`, `rapid_fire_turret`)
        if c_cons and rng.random() < 0.4:
            victim = rng.choice(c_cons)
            c_blue["constructions"] = [
                c for c in c_cons if int(c["index"]) != int(victim["index"])
            ]
            if not c_blue["constructions"]:
                c_blue.pop("constructions", None)
            if not c_contr:
                c_blue.pop("contraptions", None)
            return cand, {
                "type": "remove_construction",
                "side": "blue",
                "name": victim["name"],
                "index": int(victim["index"]),
            }

        cname = rng.choice(["defensive_wall", "anti_armor_turret", "rapid_fire_turret"])
        fp = cons_cat[cname]["footprint"]
        placed = _sample_free_position(
            rng,
            int(fp["width"]),
            int(fp["depth"]),
            False,
            c_blue,
            catalog,
            allow_flank=False,
            y_bounds=(-240, -40),
        )
        if placed is None:
            continue
        next_cidx = max((int(c["index"]) for c in c_cons), default=-1) + 1
        c_cons.append({"name": cname, "index": next_cidx, "position": {"x": placed[0], "y": placed[1]}})
        if not c_contr:
            c_blue.pop("contraptions", None)
        return cand, {
            "type": "add_construction",
            "side": "blue",
            "name": cname,
            "index": next_cidx,
        }

    # Explicit deterministic fallback: place shield or missile -> remove existing contraption/construction
    cand = copy.deepcopy(layout)
    c_blue = cand["blue"]
    orig_contr = blue.get("contraptions") or []
    orig_cons = blue.get("constructions") or []
    existing_coords = {(c["name"], int(c["position"]["x"]), int(c["position"]["y"])) for c in orig_contr}
    next_idx = max((int(c["index"]) for c in orig_contr), default=-1) + 1
    for kind, x_cands, py in (
        ("shield", (0, -100, 100, -180, 180), -100),
        ("missile", (0, -100, 100, -180, 180), -40),
    ):
        for px in x_cands:
            if (kind, px, py) not in existing_coords:
                c_contr = c_blue.setdefault("contraptions", [])
                c_contr.append({"name": kind, "index": next_idx, "position": {"x": px, "y": py}})
                return cand, {
                    "type": "add_contraption",
                    "side": "blue",
                    "name": kind,
                    "index": next_idx,
                    "fallback": True,
                }
    if orig_contr:
        victim = orig_contr[0]
        c_blue["contraptions"] = [c for c in orig_contr if int(c["index"]) != int(victim["index"])]
        if not c_blue["contraptions"]:
            c_blue.pop("contraptions", None)
        return cand, {
            "type": "remove_contraption",
            "side": "blue",
            "name": victim["name"],
            "index": int(victim["index"]),
            "fallback": True,
        }
    if orig_cons:
        victim = orig_cons[0]
        c_blue["constructions"] = [c for c in orig_cons if int(c["index"]) != int(victim["index"])]
        if not c_blue["constructions"]:
            c_blue.pop("constructions", None)
        return cand, {
            "type": "remove_construction",
            "side": "blue",
            "name": victim["name"],
            "index": int(victim["index"]),
            "fallback": True,
        }
    return None


# ---------------------------------------------------------------------------
# Theme 5: battle_skill (aimed vs shifted strikes, summon, oil, mobile_beacon)
# ---------------------------------------------------------------------------

def _clamp_skill_point(x: int, y: int, margin: int) -> dict[str, int]:
    cx = max(BOARD_X[0] + margin, min(BOARD_X[1] - margin, x))
    cy = max(BOARD_Y[0] + margin, min(BOARD_Y[1] - margin, y))
    return {"x": int(cx), "y": int(cy)}


def _validate_skill_positions(
    sname: str,
    positions: list[dict[str, int]],
    catalog: dict[str, Any],
) -> bool:
    """Enforce battlefield containment, enemy-tower exclusion, and waypoint segment bounds."""
    spec = (catalog.get("battle_skills") or {}).get(sname)
    if spec is None or not positions:
        return False
    cat = spec.get("category")
    shape = spec.get("shape")
    enemy_towers = [
        (-int(tp["position"]["x"]), -int(tp["position"]["y"]))
        for tp in catalog["tower"]["positions"]
    ]

    if cat == "waypoint":
        if len(positions) != 3:
            return False
        for p in positions:
            if not (-340 <= p["x"] <= 340 and -290 <= p["y"] <= 290):
                return False
        for i in (0, 1):
            if math.hypot(positions[i + 1]["x"] - positions[i]["x"], positions[i + 1]["y"] - positions[i]["y"]) > 195.0:
                return False
        return True

    if cat == "summon":
        excl_r = max(25, int(round(spec.get("spawn_radius") or 0.0)))
        for p in positions:
            if not (-360 + excl_r <= p["x"] <= 360 - excl_r and -310 + excl_r <= p["y"] <= 310 - excl_r):
                return False
            if any(math.hypot(p["x"] - tx, p["y"] - ty) <= 140 + excl_r + 2 for tx, ty in enemy_towers):
                return False
        return len(positions) == 1

    if cat == "shield" or sname == "shield_airdrop":
        excl_r = int(round(spec.get("radius") or 70.0))
        for p in positions:
            if not (-360 <= p["x"] <= 360 and -310 <= p["y"] <= 310):
                return False
            if any(math.hypot(p["x"] - tx, p["y"] - ty) <= 140 + excl_r + 2 for tx, ty in enemy_towers):
                return False
        return len(positions) == 1

    if shape == "line":
        if len(positions) != 2 or positions[0] == positions[1]:
            return False
        return all(-360 <= p["x"] <= 360 and -310 <= p["y"] <= 310 for p in positions)

    if len(positions) != 1:
        return False
    p0 = positions[0]
    return -360 <= p0["x"] <= 360 and -310 <= p0["y"] <= 310


def mutate_battle_skill(
    layout: dict[str, Any],
    catalog: dict[str, Any],
    rng: random.Random,
    **_: Any,
) -> tuple[dict[str, Any], dict[str, Any]] | None:
    blue = layout["blue"]
    red = layout["red"]
    skills_cat = catalog["battle_skills"]
    red_units = red.get("units") or []
    blue_units = blue.get("units") or []

    offensive_skills = [
        "missile_strike",
        "heavy_missile_strike",
        "orbital_javelin",
        "nuke",
        "orbital_bombardment",
        "lightning_storm",
        "electromagnetic_blast",
        "electromagnetic_impact",
        "ion_blast",
        "incendiary_bomb",
        "acid_blast",
        "smoke_bomb",
        "sticky_oil_bomb",
    ]
    summon_skills = ["wasp_swarm", "rhino_assault", "underground_threat", "vulcans_descent", "mobilize_battleship"]

    for _ in range(25):
        cand = copy.deepcopy(layout)
        c_blue = cand["blue"]
        c_bs = c_blue.setdefault("battle_skills", [])
        releases = [i for i, e in enumerate(c_bs) if "positions" in e]
        roll = rng.random()

        if releases and roll < 0.30:
            # Shift an existing release skill (e.g., off-target miss vs on-target shift)
            r_pos = rng.choice(releases)
            entry = c_bs[r_pos]
            sname = entry["name"]
            spec = skills_cat[sname]
            margin = 20 if spec.get("category") == "waypoint" else int(math.ceil(spec.get("effect_range") or spec.get("radius") or 40.0))
            dx = rng.choice([-120, -80, -60, 60, 80, 120])
            dy = rng.choice([-120, -80, -60, 60, 80, 120])
            new_pos = [
                _clamp_skill_point(int(p["x"]) + dx, int(p["y"]) + dy, min(margin, 80))
                for p in entry["positions"]
            ]
            if not _validate_skill_positions(sname, new_pos, catalog):
                continue
            entry["positions"] = new_pos
            entry.pop("sub_effects", None)
            return cand, {
                "type": "shift_skill",
                "side": "blue",
                "skill": sname,
                "dx": dx,
                "dy": dy,
            }

        if releases and roll < 0.45:
            # Remove an existing release skill
            r_pos = rng.choice(releases)
            removed = c_bs.pop(r_pos)
            if not c_bs:
                c_blue.pop("battle_skills", None)
            return cand, {
                "type": "remove_skill",
                "side": "blue",
                "skill": removed["name"],
            }

        if roll < 0.80:
            # Add a strike/terrain/shield skill (half aimed directly at enemy squad, half offset/whiffed)
            sname = rng.choice(offensive_skills + ["shield_airdrop"])
            spec = skills_cat[sname]
            margin = int(math.ceil(spec.get("effect_range") or spec.get("radius") or 40.0))
            aim_enemy = sname != "shield_airdrop" and bool(red_units) and rng.random() < 0.6
            if aim_enemy:
                target_u = rng.choice(red_units)
                tx, ty = _opp_to_blue_coords(target_u["position"])
                aim_mode = "on_target"
            elif blue_units and sname == "shield_airdrop":
                target_u = rng.choice(blue_units)
                tx, ty = int(target_u["position"]["x"]), int(target_u["position"]["y"])
                aim_mode = "shield_cover"
            else:
                tx = rng.randint(-220, 220)
                ty = rng.randint(20, 220)
                aim_mode = "off_target"

            shape = spec.get("shape")
            if shape == "line":
                p1 = _clamp_skill_point(tx - 60, ty, min(margin, 60))
                p2 = _clamp_skill_point(tx + 60, ty, min(margin, 60))
                positions = [p1, p2]
            else:
                positions = [_clamp_skill_point(tx, ty, min(margin, 80))]
            if not _validate_skill_positions(sname, positions, catalog):
                continue
            c_bs.append({"name": sname, "positions": positions})
            return cand, {
                "type": "add_skill",
                "side": "blue",
                "skill": sname,
                "aim": aim_mode,
            }

        if roll < 0.92:
            # Add mobile_beacon steering an existing blue squad (segment lengths <= 150)
            if not blue_units:
                continue
            target_u = rng.choice(blue_units)
            ux, uy = int(target_u["position"]["x"]), int(target_u["position"]["y"])
            p1 = _clamp_skill_point(ux, uy, 20)
            dx1 = rng.choice([-80, 0, 80])
            dy1 = rng.choice([60, 100, 120]) if p1["y"] <= 140 else rng.choice([-80, -40, 40])
            p2 = _clamp_skill_point(p1["x"] + dx1, p1["y"] + dy1, 20)
            dx2 = rng.choice([-80, 0, 80])
            dy2 = rng.choice([60, 100, 120]) if p2["y"] <= 140 else rng.choice([-80, -40, 40])
            p3 = _clamp_skill_point(p2["x"] + dx2, p2["y"] + dy2, 20)
            positions = [p1, p2, p3]
            if not _validate_skill_positions("mobile_beacon", positions, catalog):
                continue
            c_bs.append({"name": "mobile_beacon", "positions": positions})
            return cand, {
                "type": "add_mobile_beacon",
                "side": "blue",
                "unit_index": int(target_u["index"]),
            }

        # Add summon battle skill
        sname = rng.choice(summon_skills)
        tx = rng.randint(-200, 200)
        ty = rng.randint(40, 240) if rng.random() < 0.5 else rng.randint(-200, -40)
        positions = [_clamp_skill_point(tx, ty, 50)]
        if not _validate_skill_positions(sname, positions, catalog):
            continue
        c_bs.append({"name": sname, "positions": positions})
        return cand, {
            "type": "add_skill",
            "side": "blue",
            "skill": sname,
            "aim": "summon",
        }

    # Explicit deterministic fallback: add guaranteed-valid missile_strike
    cand = copy.deepcopy(layout)
    c_blue = cand["blue"]
    c_bs = c_blue.setdefault("battle_skills", [])
    existing_ms = {
        (int(p["x"]), int(p["y"]))
        for e in c_bs
        if e["name"] == "missile_strike" and e.get("positions")
        for p in e["positions"]
    }
    pos = {"x": 80, "y": 60} if (0, 60) in existing_ms else {"x": 0, "y": 60}
    c_bs.append({"name": "missile_strike", "positions": [pos]})
    return cand, {
        "type": "add_skill",
        "side": "blue",
        "skill": "missile_strike",
        "aim": "fallback",
        "fallback": True,
    }


THEME_MUTATORS = {
    "spatial": mutate_spatial,
    "unit": mutate_unit,
    "tech_equip": mutate_tech_equip,
    "device_struct": mutate_device_struct,
    "battle_skill": mutate_battle_skill,
}


# ---------------------------------------------------------------------------
# Minimal physical probes (Section: 测试集最小物理探针 probes.jsonl.zst)
# ---------------------------------------------------------------------------

def build_minimal_probes() -> list[tuple[str, str, dict[str, Any], dict[str, Any]]]:
    """Build deterministic paired counterfactual probes for `mutations/test/probes.jsonl.zst`.

    Returns list of `(group_id, role, mutation_op, layout)` pairs covering:
    1. Strike skill on-head lethal vs shifted miss;
    2. Frontline tank vs backline DPS position swap;
    3. Sentry missile vs interceptor vs shield vs unobstructed hit;
    4. Hacker converting single-member high-value unit (`rhino`) net-score reversal.
    """
    probes: list[tuple[str, str, dict[str, Any], dict[str, Any]]] = []

    # Probe 1: Strike skill on-head vs shifted miss
    p1_base = {
        "kind": "layout",
        "map_id": 1021,
        "round": 2,
        "blue": {
            "units": [{"name": "marksman", "index": 0, "position": {"x": 0, "y": -150}}],
        },
        "red": {
            "units": [
                {"name": "fang", "index": 0, "position": {"x": 5, "y": -60}},
                {"name": "sledgehammer", "index": 1, "position": {"x": 5, "y": -120}},
            ],
        },
    }
    p1_hit = copy.deepcopy(p1_base)
    p1_hit["blue"]["battle_skills"] = [{"name": "nuke", "positions": [{"x": 0, "y": 60}]}]
    p1_miss = copy.deepcopy(p1_base)
    p1_miss["blue"]["battle_skills"] = [{"name": "nuke", "positions": [{"x": 240, "y": 200}]}]
    probes.extend([
        ("probe_strike_01", "probe_base", {"type": "probe_strike", "variant": "no_skill"}, p1_base),
        ("probe_strike_01", "probe_hit", {"type": "probe_strike", "variant": "on_head"}, p1_hit),
        ("probe_strike_01", "probe_miss", {"type": "probe_strike", "variant": "shifted_miss"}, p1_miss),
    ])

    # Probe 2: Frontline tank vs backline DPS position swap
    p2_good = {
        "kind": "layout",
        "map_id": 1021,
        "round": 2,
        "blue": {
            "units": [
                {"name": "crawler", "index": 0, "position": {"x": 5, "y": -40}},
                {"name": "marksman", "index": 1, "position": {"x": 0, "y": -160}},
            ],
        },
        "red": {
            "units": [
                {"name": "fang", "index": 0, "position": {"x": 5, "y": -60}},
                {"name": "marksman", "index": 1, "position": {"x": 0, "y": -140}},
            ],
        },
    }
    p2_bad = copy.deepcopy(p2_good)
    p2_bad["blue"]["units"][0]["position"] = {"x": 5, "y": -160}
    p2_bad["blue"]["units"][1]["position"] = {"x": 0, "y": -40}
    probes.extend([
        ("probe_order_01", "probe_good", {"type": "probe_front_back_swap", "variant": "tank_front"}, p2_good),
        ("probe_order_01", "probe_swapped", {"type": "probe_front_back_swap", "variant": "dps_front"}, p2_bad),
    ])

    # Probe 3: Sentry missile vs unobstructed / intercepted / shielded
    p3_hit = {
        "kind": "layout",
        "map_id": 1021,
        "round": 2,
        "blue": {
            "units": [
                {"name": "marksman", "index": 0, "position": {"x": 0, "y": -180}},
                {"name": "fang", "index": 1, "position": {"x": 5, "y": -50}},
            ],
        },
        "red": {
            "units": [{"name": "fang", "index": 0, "position": {"x": 5, "y": -50}}],
            "contraptions": [{"name": "missile", "index": 0, "position": {"x": 0, "y": -40}}],
        },
    }
    p3_inter = copy.deepcopy(p3_hit)
    p3_inter["blue"]["contraptions"] = [{"name": "interceptor", "index": 0, "position": {"x": 5, "y": -105}}]
    p3_shield = copy.deepcopy(p3_hit)
    p3_shield["blue"]["contraptions"] = [{"name": "shield", "index": 0, "position": {"x": 0, "y": -80}}]
    probes.extend([
        ("probe_missile_01", "probe_unblocked", {"type": "probe_missile", "variant": "hit"}, p3_hit),
        ("probe_missile_01", "probe_intercepted", {"type": "probe_missile", "variant": "interceptor"}, p3_inter),
        ("probe_missile_01", "probe_shielded", {"type": "probe_missile", "variant": "shield"}, p3_shield),
    ])

    # Probe 4: Hacker converting high-value single-member unit (`rhino`)
    p4_no_hacker = {
        "kind": "layout",
        "map_id": 1021,
        "round": 3,
        "blue": {
            "units": [{"name": "arclight", "index": 0, "position": {"x": 0, "y": -100}}],
        },
        "red": {
            "units": [{"name": "rhino", "index": 0, "position": {"x": 5, "y": -45}, "level": 2}],
        },
    }
    p4_with_hacker = {
        "kind": "layout",
        "map_id": 1021,
        "round": 3,
        "blue": {
            "units": [
                {"name": "hacker", "index": 0, "position": {"x": 5, "y": -105}, "level": 2},
                {"name": "arclight", "index": 1, "position": {"x": 40, "y": -120}},
            ],
        },
        "red": {
            "units": [{"name": "rhino", "index": 0, "position": {"x": 5, "y": -45}}],
        },
    }
    probes.extend([
        ("probe_hacker_01", "probe_no_hacker", {"type": "probe_hacker", "variant": "without_hacker"}, p4_no_hacker),
        ("probe_hacker_01", "probe_with_hacker", {"type": "probe_hacker", "variant": "with_hacker"}, p4_with_hacker),
    ])

    return probes
