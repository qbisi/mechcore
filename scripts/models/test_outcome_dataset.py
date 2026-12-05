#!/usr/bin/env python3
"""Unit and integration tests for `scripts/models/` Combat Outcome dataset tools."""

from __future__ import annotations

import copy
import json
from pathlib import Path
import random
import subprocess
import sys
import tempfile
import unittest

MODELS_DIR = Path(__file__).resolve().parent
REPO_ROOT = MODELS_DIR.parents[1]
if str(MODELS_DIR) not in sys.path:
    sys.path.insert(0, str(MODELS_DIR))

from layout_codec import (  # noqa: E402
    assemble_fight_dict,
    compute_cluster_key,
    compute_r1_fingerprint,
    fight_to_verify_yaml,
    iter_zst_jsonl,
    layout_to_state,
    load_unit_prices,
    merge_expanded_sub_effects,
    needs_skill_expansion,
    open_zst_write,
    state_side_to_layout_side,
)
from mutators import (  # noqa: E402
    THEME_MUTATORS,
    aabb_overlap,
    box_inside_region,
    build_minimal_probes,
    effective_span,
    snap_to_grid,
)
from outcome_dataset import (  # noqa: E402
    UnionFind,
    bucket_rng,
    bucket_selected,
    parse_bucket_selectors,
)
from rpc_client import RpcClient  # noqa: E402

RELEASE_BIN = REPO_ROOT / "target" / "release" / "mechcore"
DEBUG_BIN = REPO_ROOT / "target" / "debug" / "mechcore"


def find_mechcore_bin() -> Path:
    if RELEASE_BIN.is_file():
        return RELEASE_BIN
    return DEBUG_BIN


class TestUnitPricesAndClustering(unittest.TestCase):
    def test_load_unit_prices_and_top2_clustering(self) -> None:
        prices = load_unit_prices(REPO_ROOT)
        self.assertEqual(prices["fang"], 100)
        self.assertEqual(prices["fortress"], 400)
        self.assertEqual(prices["war_factory"], 800)

        # Crawler excluded; level weighting = base * (1 + level) / 2
        side = {
            "units": [
                {"name": "crawler", "index": 0, "level": 9, "position": {"x": 5, "y": -50}},
                {"name": "fang", "index": 1, "level": 1, "position": {"x": 0, "y": -60}},
                {"name": "marksman", "index": 2, "level": 3, "position": {"x": 0, "y": -150}},
                {"name": "arclight", "index": 3, "level": 3, "position": {"x": 40, "y": -150}},
            ]
        }
        # arclight == marksman == 100*(1+3)/2 = 200 -> tie broken alphabetically!
        self.assertEqual(compute_cluster_key(side, prices), ["arclight", "marksman"])

        crawler_only = {"units": [{"name": "crawler", "index": 0, "position": {"x": 5, "y": -50}}]}
        self.assertEqual(compute_cluster_key(crawler_only, prices), ["crawler_only"])

    def test_zst_roundtrip_and_r1_union_find(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            p = Path(td) / "sample.jsonl.zst"
            rows = [{"id": 1, "text": "alpha"}, {"id": 2, "text": "beta"}]
            with open_zst_write(p) as fh:
                for r in rows:
                    fh.write(json.dumps(r) + "\n")
            self.assertEqual(list(iter_zst_jsonl(p)), rows)

        uf = UnionFind(4)
        uf.union(0, 2)
        uf.union(2, 3)
        self.assertEqual(uf.find(0), uf.find(3))
        self.assertNotEqual(uf.find(0), uf.find(1))

        s1 = {"officers": ["speed_specialist"], "units": [{"name": "fang", "position": {"x": 0, "y": -50}}]}
        s2 = {"officers": ["speed_specialist"], "units": [{"name": "fang", "position": {"x": 0, "y": -50}, "rotated": False}]}
        self.assertEqual(compute_r1_fingerprint(s1), compute_r1_fingerprint(s2))

    def test_state_side_recovered_source_default_is_legacy(self) -> None:
        raw_state_side = {
            "units": [
                {"name": "fang", "index": 0, "position": {"x": 5, "y": -50}, "recovered": True},
                {"name": "arclight", "index": 1, "source": "delivered", "position": {"x": 0, "y": -100}, "recovered": True},
                {"name": "marksman", "index": 2, "position": {"x": 0, "y": -150}},
            ]
        }
        projected = state_side_to_layout_side(raw_state_side, {}, strip_history=False)
        self.assertEqual(projected.get("recovered"), [1])
        self.assertEqual([u["index"] for u in projected["units"]], [2])


class TestMutatorsAndRpcParity(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.mechcore_bin = find_mechcore_bin()
        if not cls.mechcore_bin.is_file():
            raise unittest.SkipTest("no built mechcore binary available")
        cls.rpc = RpcClient(cls.mechcore_bin, parallel=4)
        cls.rpc.start()
        cls.catalog = cls.rpc.catalog()

    @classmethod
    def tearDownClass(cls) -> None:
        cls.rpc.close()

    def test_geometry_helpers(self) -> None:
        self.assertEqual(effective_span(50, 20, False, 0, -50), (50, 20))
        self.assertEqual(effective_span(50, 20, True, 0, -50), (20, 50))
        # On flank, rotated swaps back!
        self.assertEqual(effective_span(50, 20, False, -330, 50), (20, 50))
        self.assertEqual(effective_span(50, 20, True, -330, 50), (50, 20))
        self.assertEqual(snap_to_grid(0, 0, 50, 20), (5, 0))
        self.assertTrue(box_inside_region(-330, 50, 20, 50, allow_flank=True))
        self.assertFalse(box_inside_region(-330, 50, 20, 50, allow_flank=False))
        self.assertTrue(aabb_overlap((0, -50, 40, 20), (20, -55, 40, 20)))
        self.assertFalse(aabb_overlap((0, -50, 40, 20), (40, -50, 40, 20)))

    def test_all_five_mutators_and_equipment_remove_only(self) -> None:
        base = {
            "kind": "layout",
            "map_id": 1021,
            "round": 4,
            "blue": {
                "techs": {"fang": ["range_enhancement"]},
                "units": [
                    {
                        "name": "fang",
                        "index": 0,
                        "position": {"x": 5, "y": -50},
                        "equipments": ["heavy_armor"],
                    },
                    {"name": "marksman", "index": 1, "position": {"x": 0, "y": -140}},
                    {"name": "arclight", "index": 2, "position": {"x": 60, "y": -140}},
                ],
                "contraptions": [{"name": "shield", "index": 0, "position": {"x": 0, "y": -80}}],
                "battle_skills": [{"name": "missile_strike", "positions": [{"x": 0, "y": 80}]}],
            },
            "red": {
                "units": [
                    {"name": "crawler", "index": 0, "position": {"x": 5, "y": -50}},
                    {"name": "arclight", "index": 1, "position": {"x": 0, "y": -120}},
                ],
                "contraptions": [{"name": "missile", "index": 0, "position": {"x": 0, "y": -40}}],
            },
        }
        rng = random.Random(12345)
        for theme, fn in THEME_MUTATORS.items():
            produced = []
            for _ in range(15):
                res = fn(base, self.catalog, rng)
                if res is not None:
                    v_lay, mop = res
                    # Hard spec rule: never add equipment on tech_equip theme
                    if mop["type"] == "remove_equipment":
                        self.assertFalse(
                            any(u.get("equipments") for u in v_lay["blue"]["units"])
                        )
                    self.assertNotIn("add_equipment", json.dumps(mop))
                    produced.append((v_lay, mop))
            self.assertGreater(len(produced), 0, f"theme {theme} produced no variants")

            # Simulate first valid variant through RPC to prove legality
            v_lay, _ = produced[0]
            if needs_skill_expansion(v_lay):
                exp_st = self.rpc.expand_state(layout_to_state(v_lay, 1))
                v_lay = merge_expanded_sub_effects(v_lay, exp_st)
            res = self.rpc.simulate_batch([(layout_to_state(v_lay, 1), 42)])[0]
            self.assertTrue(res["ok"], f"{theme} rejected by engine: {res}")

    def test_minimal_probes_and_random_circle_verify_parity(self) -> None:
        probes = build_minimal_probes()
        self.assertGreaterEqual(len(probes), 9)
        for gid, role, mop, lay in probes:
            res = self.rpc.simulate_batch([(layout_to_state(lay, 1), 101)])[0]
            self.assertTrue(res["ok"], f"{gid}/{role} failed: {res}")

        # Verify random-circle skill expansion + standing entries pass `mechcore verify`!
        rc_lay = {
            "kind": "layout",
            "map_id": 1021,
            "round": 3,
            "blue": {
                "units": [{"name": "crawler", "index": 0, "position": {"x": 5, "y": -60}}],
                "battle_skills": [
                    {"name": "shield_airdrop", "standing": {"position": {"x": 0, "y": -80}}},
                    {"name": "orbital_bombardment", "positions": [{"x": 0, "y": 80}]},
                    {"name": "mobile_beacon", "positions": [{"x": 0, "y": -60}, {"x": 0, "y": 0}, {"x": 0, "y": 60}]},
                ],
            },
            "red": {
                "units": [{"name": "marksman", "index": 0, "position": {"x": 0, "y": -100}}],
            },
        }
        self.assertTrue(needs_skill_expansion(rc_lay))
        exp_st = self.rpc.expand_state(layout_to_state(rc_lay, 1))
        rc_exp = merge_expanded_sub_effects(rc_lay, exp_st)
        self.assertEqual(len(rc_exp["blue"]["battle_skills"][1]["sub_effects"]), 15)

        # Round-trip expanded state back to layout side cleanly
        round_tripped_blue = state_side_to_layout_side(exp_st["blue"], self.catalog, strip_history=True)
        self.assertEqual(len(round_tripped_blue["battle_skills"]), 3)

        sim = self.rpc.simulate_batch([(layout_to_state(rc_exp, 1), 777)])[0]
        self.assertTrue(sim["ok"], sim)
        fight = assemble_fight_dict(rc_exp, 777, sim["outcome"], sim["tick"])
        with tempfile.TemporaryDirectory() as td:
            fpath = Path(td) / "fight.yaml"
            fpath.write_text(fight_to_verify_yaml(fight), encoding="utf-8")
            cp = subprocess.run(
                [str(self.mechcore_bin), "verify", str(fpath)],
                capture_output=True,
                text=True,
                check=True,
            )
            rep = json.loads(cp.stdout)
            self.assertTrue(rep["valid"], rep)
            self.assertEqual(rep["differences"], [], rep)

    def test_all_sub_operators_rpc_validity(self) -> None:
        b_r1 = {
            "kind": "layout",
            "map_id": 1021,
            "round": 1,
            "blue": {
                "officers": ["cost_control_specialist"],
                "units": [
                    {"name": "arclight", "index": 0, "position": {"x": 0, "y": -140}},
                    {"name": "fang", "index": 1, "position": {"x": 5, "y": -50}},
                    {"name": "crawler", "index": 2, "position": {"x": -45, "y": -50}},
                ],
            },
            "red": {
                "units": [
                    {"name": "marksman", "index": 0, "position": {"x": 0, "y": -150}},
                    {"name": "fang", "index": 1, "position": {"x": 5, "y": -60}},
                ],
            },
        }
        b_r2 = {
            "kind": "layout",
            "map_id": 1021,
            "round": 2,
            "blue": {
                "techs": {"fang": ["range_enhancement"]},
                "units": [
                    {"name": "fang", "index": 0, "position": {"x": 5, "y": -50}, "equipments": ["heavy_armor"]},
                    {"name": "sledgehammer", "index": 1, "position": {"x": 5, "y": -120}},
                    {"name": "marksman", "index": 2, "position": {"x": -60, "y": -150}},
                    {"name": "crawler", "index": 3, "position": {"x": -330, "y": 85}, "travelling": True},
                ],
                "contraptions": [{"name": "shield", "index": 0, "position": {"x": 0, "y": -80}}],
                "battle_skills": [
                    {"name": "missile_strike", "positions": [{"x": 0, "y": 80}]},
                    {"name": "orbital_bombardment", "positions": [{"x": 0, "y": 90}]},
                ],
            },
            "red": {
                "units": [
                    {"name": "arclight", "index": 0, "position": {"x": 0, "y": -120}},
                    {"name": "crawler", "index": 1, "position": {"x": 5, "y": -50}},
                ],
                "contraptions": [{"name": "missile", "index": 0, "position": {"x": 0, "y": -40}}],
            },
        }
        b_r6 = {
            "kind": "layout",
            "map_id": 1021,
            "round": 6,
            "blue": {
                "techs": {"arclight": ["range_enhancement"], "marksman": ["range_enhancement"]},
                "units": [
                    {"name": "arclight", "index": 0, "position": {"x": 0, "y": -110}, "level": 2},
                    {"name": "marksman", "index": 1, "position": {"x": 0, "y": -180}, "equipments": ["heavy_armor"]},
                    {"name": "crawler", "index": 2, "position": {"x": 330, "y": 105}},
                ],
                "constructions": [{"name": "defensive_wall", "index": 0, "position": {"x": 60, "y": -75}}],
                "contraptions": [{"name": "interceptor", "index": 0, "position": {"x": -55, "y": -105}}],
                "battle_skills": [{"name": "rhino_assault", "positions": [{"x": 0, "y": 60}]}],
            },
            "red": {
                "units": [
                    {"name": "fang", "index": 0, "position": {"x": 5, "y": -60}},
                    {"name": "fortress", "index": 1, "position": {"x": 0, "y": -140}},
                ],
            },
        }
        boards = [b_r1, b_r2, b_r6]
        rng = random.Random(20261205)

        required: dict[str, set[Any]] = {
            "spatial": {"shift_unit", "rotate_unit", ("flank_transfer", True), ("flank_transfer", False), "swap_units"},
            "unit": {"add_unit", "swap_unit", "set_level", "drop_unit"},
            "tech_equip": {"add_tech", "remove_tech", "remove_equipment"},
            "device_struct": {"add_contraption", "remove_contraption", "add_construction", "remove_construction"},
            "battle_skill": {"add_skill", "shift_skill", "remove_skill", "add_mobile_beacon", "shield_airdrop", "random_circle", "summon"},
        }
        summon_names = {"wasp_swarm", "rhino_assault", "underground_threat", "vulcans_descent", "mobilize_battleship"}
        rc_names = {"orbital_bombardment", "lightning_storm"}

        sim_candidates: list[tuple[str, dict[str, Any], dict[str, Any]]] = []
        for theme, req in required.items():
            fn = THEME_MUTATORS[theme]
            seen: set[Any] = set()
            tries = 0
            while (not req.issubset(seen) or tries < 10) and tries < 600:
                board = boards[tries % len(boards)]
                tries += 1
                res = fn(board, self.catalog, rng)
                if res is None:
                    continue
                v_lay, mop = res
                t = mop["type"]
                prev_len = len(seen)
                seen.add(t)
                if t == "flank_transfer":
                    seen.add(("flank_transfer", bool(mop["to_flank"])))
                if t == "add_skill":
                    sk = mop["skill"]
                    if sk == "shield_airdrop":
                        seen.add("shield_airdrop")
                    if sk in rc_names:
                        seen.add("random_circle")
                    if sk in summon_names:
                        seen.add("summon")
                # Simulate every newly discovered variant + the first few samples of each theme
                if len(seen) > prev_len or tries <= 6:
                    sim_candidates.append((theme, v_lay, mop))
            self.assertTrue(req.issubset(seen), f"{theme} missing sub-ops: {sorted(req - seen)}")

        # Expand random-circle skills and simulate all collected variants through RPC
        sim_jobs = []
        for theme, v_lay, mop in sim_candidates:
            lay = v_lay
            if needs_skill_expansion(lay):
                exp_st = self.rpc.expand_state(layout_to_state(lay, 1))
                lay = merge_expanded_sub_effects(lay, exp_st)
            sim_jobs.append((theme, mop, layout_to_state(lay, 1)))

        resps = self.rpc.simulate_batch([(st, 55 + idx) for idx, (_, _, st) in enumerate(sim_jobs)])
        for (theme, mop, _), res in zip(sim_jobs, resps):
            self.assertTrue(res["ok"], f"{theme} op={mop} rejected by RPC: {res}")

    def test_mutator_fallbacks_on_extreme_boards(self) -> None:
        # Board with maxed 4 techs on single unit and no equipment (round 1)
        all_techs = sorted(self.catalog["technologies"]["arclight"].keys())[:4]
        full_tech_r1 = {
            "kind": "layout",
            "map_id": 1021,
            "round": 1,
            "blue": {
                "techs": {"arclight": all_techs},
                "units": [{"name": "arclight", "index": 0, "position": {"x": 0, "y": -140}}],
            },
            "red": {"units": [{"name": "fang", "index": 0, "position": {"x": 5, "y": -50}}]},
        }
        # Densely packed board (excluding Energy Tower footprints) to stress spatial/device fallbacks
        crowded_units = []
        idx = 0
        for y in range(-280, -30, 50):
            for x in range(-260, 261, 60):
                # Skip positions overlapping towers at (+-140, -170) (50x50 tower vs 40x40 arclight -> |dx|<45, |dy|<45)
                if abs(y - (-170)) < 45 and (abs(x - (-140)) < 45 or abs(x - 140) < 45):
                    continue
                crowded_units.append({"name": "arclight", "index": idx, "position": {"x": x, "y": y}})
                idx += 1
        crowded_board = {
            "kind": "layout",
            "map_id": 1021,
            "round": 3,
            "blue": {"units": crowded_units},
            "red": {"units": [{"name": "fang", "index": 0, "position": {"x": 5, "y": -50}}]},
        }
        rng = random.Random(999)
        for board in (full_tech_r1, crowded_board):
            for theme, fn in THEME_MUTATORS.items():
                res = fn(board, self.catalog, rng)
                self.assertIsNotNone(res, f"{theme} returned None on extreme board round={board['round']}")
                v_lay, mop = res
                self.assertNotIn("add_equipment", json.dumps(mop))
                if needs_skill_expansion(v_lay):
                    exp_st = self.rpc.expand_state(layout_to_state(v_lay, 1))
                    v_lay = merge_expanded_sub_effects(v_lay, exp_st)
                sim = self.rpc.simulate_batch([(layout_to_state(v_lay, 1), 17)])[0]
                self.assertTrue(sim["ok"], f"{theme} fallback op={mop} rejected: {sim}")

    def test_cross_side_swap_sub_effects_reexpansion(self) -> None:
        src_lay = {
            "kind": "layout",
            "map_id": 1021,
            "round": 4,
            "blue": {
                "units": [{"name": "crawler", "index": 0, "position": {"x": 5, "y": -60}}],
                "battle_skills": [{"name": "orbital_bombardment", "positions": [{"x": 0, "y": 80}]}],
            },
            "red": {"units": [{"name": "fang", "index": 0, "position": {"x": 5, "y": -60}}]},
        }
        exp_src = self.rpc.expand_state(layout_to_state(src_lay, 1))
        # strip_history=True (used for cross rosters) must drop cached sub_effects
        stripped_side = state_side_to_layout_side(exp_src["blue"], self.catalog, strip_history=True)
        self.assertNotIn("sub_effects", stripped_side["battle_skills"][0])

        # Move that side to RED in a cross layout and re-expand via RPC
        cross_lay = {
            "kind": "layout",
            "map_id": 1021,
            "round": 4,
            "blue": {"units": [{"name": "marksman", "index": 0, "position": {"x": 0, "y": -140}}]},
            "red": stripped_side,
        }
        self.assertTrue(needs_skill_expansion(cross_lay))
        exp_cross = self.rpc.expand_state(layout_to_state(cross_lay, 1))
        cross_lay = merge_expanded_sub_effects(cross_lay, exp_cross)
        sim = self.rpc.simulate_batch([(layout_to_state(cross_lay, 1), 321)])[0]
        self.assertTrue(sim["ok"], sim)

        fight = assemble_fight_dict(cross_lay, 321, sim["outcome"], sim["tick"])
        with tempfile.TemporaryDirectory() as td:
            fpath = Path(td) / "cross_reexpanded.yaml"
            fpath.write_text(fight_to_verify_yaml(fight), encoding="utf-8")
            cp = subprocess.run(
                [str(self.mechcore_bin), "verify", str(fpath)],
                capture_output=True,
                text=True,
                check=True,
            )
            rep = json.loads(cp.stdout)
            self.assertTrue(rep["valid"], rep)
            self.assertEqual(rep["differences"], [], rep)

    def test_bucket_selection_and_rng_independence(self) -> None:
        self.assertTrue(bucket_selected("cross/train", []))
        sel = parse_bucket_selectors("cross/train, mutations/val/, mutations/*/battle_skill")
        self.assertEqual(sel, ["cross/train", "mutations/val", "mutations/*/battle_skill"])
        self.assertTrue(bucket_selected("cross/train", sel))
        self.assertFalse(bucket_selected("cross/val", sel))
        self.assertTrue(bucket_selected("mutations/val/spatial", sel))
        self.assertTrue(bucket_selected("mutations/train/battle_skill", sel))
        self.assertFalse(bucket_selected("mutations/train/unit", sel))
        self.assertFalse(bucket_selected("real/train", sel))

        r1a = bucket_rng(42, "cross/train").randint(1, 10**9)
        r1b = bucket_rng(42, "cross/train").randint(1, 10**9)
        r2 = bucket_rng(42, "cross/val").randint(1, 10**9)
        self.assertEqual(r1a, r1b)
        self.assertNotEqual(r1a, r2)


if __name__ == "__main__":
    unittest.main()
