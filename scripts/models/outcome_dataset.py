#!/usr/bin/env python3
"""Offline Combat Outcome dataset scaffold, auditor, and user systemd runner.

Implements the pipeline specified in `docs/spec/dataset/combat-outcome.md`:
  1. `rosters`  : filter 1v1 matches, extract deployed round states via `mechcore rpc`,
                  cluster by top-2 unit investment, and split chronologically with
                  Union-Find R1 template isolation (`train` / `val` / `test`).
  2. `generate` : run `real/`, `cross/`, 5-theme `mutations/`, and `probes` through
                  persistent `mechcore rpc --parallel` with `M=8` seeds (CRN inside
                  every counterfactual group) and atomic resumable `.jsonl.zst` buckets.
  3. `audit`    : enforce all 5 zero-leak, degree-cap, hash-closure, and
                  `mechcore verify` assertions on generated `outcome_<version>/`.
  4. `run`      : execute `rosters` (when absent) -> `generate` -> `audit`.
  5. `service`  : install/start/stop/status/logs for user unit
                  `mechcore-outcome-dataset.service`.
"""

from __future__ import annotations

import argparse
from collections import Counter, defaultdict
from concurrent.futures import ThreadPoolExecutor
import copy
import datetime as dt
import fnmatch
import hashlib
import json
import math
import os
from pathlib import Path
import random
import shlex
import signal
import subprocess
import sys
import tempfile
import time
from typing import Any

MODELS_DIR = Path(__file__).resolve().parent
REPO_ROOT = MODELS_DIR.parents[1]
if str(MODELS_DIR) not in sys.path:
    sys.path.insert(0, str(MODELS_DIR))

from layout_codec import (  # noqa: E402
    ALLOWED_1V1_MAPS,
    assemble_fight_dict,
    canonical_json_hash,
    compute_cluster_key,
    compute_layout_hash,
    compute_r1_fingerprint,
    extract_round_numbers_fast,
    fight_to_verify_yaml,
    iter_zst_jsonl,
    layout_to_state,
    load_unit_prices,
    merge_expanded_sub_effects,
    needs_skill_expansion,
    open_zst_write,
    parse_match_header_fast,
    sha256_file,
    state_side_to_layout_side,
    strip_sub_effects,
)
from mutators import THEME_MUTATORS, build_minimal_probes  # noqa: E402
from rpc_client import RpcClient  # noqa: E402

DATATYPE = "outcome"
DATATYPE_VERSION = "1"
SERVICE_NAME = "mechcore-outcome-dataset.service"
THEMES = ("spatial", "unit", "tech_equip", "device_struct", "battle_skill")
ROUND_TIERS = ("R1", "R2-R4", "R5-R8", "R9+")


def log(msg: str) -> None:
    ts = dt.datetime.now().strftime("%Y-%m-%d %H:%M:%S")
    print(f"[{ts}] {msg}", flush=True)


def round_tier(round_num: int) -> str:
    if round_num <= 1:
        return "R1"
    if round_num <= 4:
        return "R2-R4"
    if round_num <= 8:
        return "R5-R8"
    return "R9+"


def parse_bucket_selectors(raw: str) -> list[str]:
    """Parse comma-separated `--only` bucket keys, prefixes, or globs."""
    return [tok.strip().strip("/") for tok in (raw or "").split(",") if tok.strip()]


def bucket_selected(bucket_key: str, selectors: list[str]) -> bool:
    """Return True if `bucket_key` matches `selectors` (or `selectors` is empty)."""
    if not selectors:
        return True
    for sel in selectors:
        if bucket_key == sel or bucket_key.startswith(sel + "/") or fnmatch.fnmatchcase(bucket_key, sel):
            return True
    return False


def bucket_rng(base_seed: int, bucket_key: str) -> random.Random:
    """Derive a deterministic per-bucket RNG independent of other buckets."""
    digest = hashlib.sha256(f"{base_seed}:{bucket_key}".encode("utf-8")).digest()
    return random.Random(int.from_bytes(digest[:8], "big"))


def default_replay_root() -> Path:
    sibling = REPO_ROOT.parent / "mechcore-replay"
    if sibling.is_dir():
        return sibling
    return REPO_ROOT / "work" / "replay"


def find_match_files(replay_root: Path) -> list[Path]:
    files: list[Path] = []
    for sub in ("tournaments", "matches"):
        root = replay_root / sub
        if root.is_dir():
            files.extend(root.rglob("*.yaml"))
    files.sort()
    return files


def match_sort_key(path: Path, replay_root: Path) -> tuple[str, str]:
    rel = path.relative_to(replay_root).as_posix()
    # Tournament directories carry YYYY-MM-DD prefixes which preserve chronological order.
    stem = path.stem
    return (rel, stem)


class UnionFind:
    def __init__(self, n: int) -> None:
        self.parent = list(range(n))

    def find(self, x: int) -> int:
        while self.parent[x] != x:
            self.parent[x] = self.parent[self.parent[x]]
            x = self.parent[x]
        return x

    def union(self, a: int, b: int) -> None:
        ra, rb = self.find(a), self.find(b)
        if ra != rb:
            if ra < rb:
                self.parent[rb] = ra
            else:
                self.parent[ra] = rb


# ---------------------------------------------------------------------------
# Subcommand 1: rosters
# ---------------------------------------------------------------------------

def cmd_rosters(args: argparse.Namespace) -> None:
    root = Path(args.root).resolve()
    replay_root = Path(args.replay_root).resolve()
    rosters_dir = root / "rosters"
    manifest_path = rosters_dir / "manifest.json"
    if manifest_path.exists() and not args.force:
        log(f"rosters already exist at {rosters_dir} (pass --force to rebuild)")
        return

    match_files = find_match_files(replay_root)
    if args.max_matches:
        match_files = match_files[: args.max_matches]
    if not match_files:
        raise RuntimeError(f"no match YAML files found under {replay_root}")

    unit_prices = load_unit_prices(REPO_ROOT)
    candidates: list[dict[str, Any]] = []
    skipped_filter = Counter()

    for path in match_files:
        txt = path.read_text(encoding="utf-8", errors="replace")
        hdr = parse_match_header_fast(txt)
        if hdr.get("kind") != "match":
            skipped_filter["not_match"] += 1
            continue
        map_id = hdr.get("map_id")
        if map_id not in ALLOWED_1V1_MAPS:
            skipped_filter["bad_map"] += 1
            continue
        b_elo = hdr.get("blue_elo", 0)
        r_elo = hdr.get("red_elo", 0)
        if min(b_elo, r_elo) <= args.min_elo:
            skipped_filter["low_elo"] += 1
            continue
        rounds = extract_round_numbers_fast(txt)
        if not rounds:
            skipped_filter["no_rounds"] += 1
            continue
        rel = path.relative_to(replay_root).as_posix()
        candidates.append(
            {
                "match_id": path.stem,
                "relpath": rel,
                "sort_key": match_sort_key(path, replay_root),
                "text": txt,
                "rounds": rounds,
                "map_id": map_id,
                "orig_seed": hdr.get("seed", 1),
            }
        )

    log(
        f"rosters: {len(candidates)}/{len(match_files)} matches passed "
        f"(min_elo>{args.min_elo}, skipped={dict(skipped_filter)})"
    )
    if not candidates:
        raise RuntimeError("zero eligible matches after filtering")

    with RpcClient(args.mechcore, parallel=args.parallel) as rpc:
        catalog = rpc.catalog()

        # Batch-convert every candidate match round using pipelined RPC.
        requests: list[tuple[str, dict[str, Any]]] = []
        job_meta: list[tuple[int, int]] = []
        for m_idx, item in enumerate(candidates):
            for rnum in item["rounds"]:
                requests.append(
                    (
                        "convert",
                        {
                            "input": item["text"],
                            "to": "state",
                            "round": rnum,
                            "apply_actions": True,
                            "expanded": True,
                        },
                    )
                )
                job_meta.append((m_idx, rnum))

        log(f"rosters: converting {len(requests)} round states via mechcore rpc...")
        t0 = time.time()
        responses = rpc.call_many(requests)
        log(f"rosters: converted {len(requests)} states in {time.time() - t0:.1f}s")

    # Organize extracted sides per match.
    match_rounds: dict[int, list[dict[str, Any]]] = defaultdict(list)
    r1_fps_by_match: dict[int, set[str]] = defaultdict(set)
    convert_errors = 0

    for (m_idx, rnum), resp in zip(job_meta, responses):
        if "error" in resp:
            convert_errors += 1
            continue
        st = resp["result"]["state"]
        try:
            blue_norm = state_side_to_layout_side(st["blue"], catalog, strip_history=True)
            red_norm = state_side_to_layout_side(st["red"], catalog, strip_history=True)
        except (KeyError, TypeError, ValueError):
            convert_errors += 1
            continue

        # Must have valid non-empty units on both sides.
        if not blue_norm.get("units") or not red_norm.get("units"):
            continue

        r1_b = compute_r1_fingerprint(blue_norm) if rnum == 1 else None
        r1_r = compute_r1_fingerprint(red_norm) if rnum == 1 else None
        if r1_b:
            r1_fps_by_match[m_idx].add(r1_b)
        if r1_r:
            r1_fps_by_match[m_idx].add(r1_r)

        match_rounds[m_idx].append(
            {
                "round": rnum,
                "map_id": int(st.get("map_id", candidates[m_idx]["map_id"])),
                "seed": int(st.get("seed", candidates[m_idx]["orig_seed"])),
                "blue": blue_norm,
                "red": red_norm,
                "blue_cluster": compute_cluster_key(blue_norm, unit_prices),
                "red_cluster": compute_cluster_key(red_norm, unit_prices),
                "r1_blue": r1_b,
                "r1_red": r1_r,
            }
        )

    valid_matches = sorted(match_rounds.keys())
    log(
        f"rosters: extracted {sum(len(v) for v in match_rounds.values())} valid rounds "
        f"across {len(valid_matches)} matches (convert_errors={convert_errors})"
    )

    # Zero-leakage split: group matches sharing any R1 opening template fingerprint.
    idx_map = {m_idx: pos for pos, m_idx in enumerate(valid_matches)}
    uf = UnionFind(len(valid_matches))
    fp_first_owner: dict[str, int] = {}
    for pos, m_idx in enumerate(valid_matches):
        for fp in r1_fps_by_match.get(m_idx, ()):
            if fp in fp_first_owner:
                uf.union(fp_first_owner[fp], pos)
            else:
                fp_first_owner[fp] = pos

    groups: dict[int, list[int]] = defaultdict(list)
    for pos, m_idx in enumerate(valid_matches):
        groups[uf.find(pos)].append(m_idx)

    # Sort component groups chronologically by their latest member match so newer tournaments
    # go into test (10%), then val (10%), then train (80%).
    group_list = sorted(
        groups.values(),
        key=lambda g: max(candidates[m_idx]["sort_key"] for m_idx in g),
    )
    total_matches = len(valid_matches)
    test_target = max(1, round(total_matches * 0.10))
    val_target = max(1, round(total_matches * 0.10))

    splits: dict[str, str] = {}
    split_counts = {"train": 0, "val": 0, "test": 0}
    # Assign newest groups to test, then val, then train.
    for g in reversed(group_list):
        if split_counts["test"] < test_target:
            sp = "test"
        elif split_counts["val"] < val_target:
            sp = "val"
        else:
            sp = "train"
        for m_idx in g:
            splits[candidates[m_idx]["match_id"]] = sp
            split_counts[sp] += 1

    # Write rosters/<split>/{rosters.jsonl, clusters.json, real_pairs.jsonl}.
    rosters_dir.mkdir(parents=True, exist_ok=True)
    for sp in ("train", "val", "test"):
        (rosters_dir / sp).mkdir(parents=True, exist_ok=True)

    seen_roster_hash: dict[str, dict[str, str]] = {"train": {}, "val": {}, "test": {}}
    roster_rows: dict[str, list[dict[str, Any]]] = {"train": [], "val": [], "test": []}
    clusters_idx: dict[str, dict[str, dict[str, list[str]]]] = {
        "train": defaultdict(lambda: defaultdict(list)),
        "val": defaultdict(lambda: defaultdict(list)),
        "test": defaultdict(lambda: defaultdict(list)),
    }
    real_pairs: dict[str, list[dict[str, Any]]] = {"train": [], "val": [], "test": []}
    r1_split_fps: dict[str, set[str]] = {"train": set(), "val": set(), "test": set()}

    for m_idx in valid_matches:
        item = candidates[m_idx]
        mid = item["match_id"]
        sp = splits[mid]
        for rnd_info in match_rounds[m_idx]:
            rnum = rnd_info["round"]
            if rnd_info["r1_blue"]:
                r1_split_fps[sp].add(rnd_info["r1_blue"])
            if rnd_info["r1_red"]:
                r1_split_fps[sp].add(rnd_info["r1_red"])

            side_ids: dict[str, str] = {}
            for sname, ckey_name, r1_name in (
                ("blue", "blue_cluster", "r1_blue"),
                ("red", "red_cluster", "r1_red"),
            ):
                side_obj = rnd_info[sname]
                shash = canonical_json_hash(side_obj)
                if shash in seen_roster_hash[sp]:
                    side_ids[sname] = seen_roster_hash[sp][shash]
                else:
                    rid = f"{sp}_{len(roster_rows[sp]):06d}"
                    seen_roster_hash[sp][shash] = rid
                    ckey = rnd_info[ckey_name]
                    roster_rows[sp].append(
                        {
                            "roster_id": rid,
                            "match_id": mid,
                            "round": rnum,
                            "side": sname,
                            "cluster_key": ckey,
                            "r1_fingerprint": rnd_info[r1_name],
                            "side_hash": shash,
                            "layout_side": side_obj,
                        }
                    )
                    clusters_idx[sp][str(rnum)][json.dumps(ckey)].append(rid)
                    side_ids[sname] = rid

            real_pairs[sp].append(
                {
                    "pair_id": f"real_{mid}_r{rnum}",
                    "match_id": mid,
                    "match_relpath": item["relpath"],
                    "round": rnum,
                    "map_id": rnd_info["map_id"],
                    "seed": rnd_info["seed"],
                    "blue_roster_id": side_ids["blue"],
                    "red_roster_id": side_ids["red"],
                }
            )

    for sp in ("train", "val", "test"):
        sp_dir = rosters_dir / sp
        with (sp_dir / "rosters.jsonl").open("w", encoding="utf-8") as fh:
            for row in roster_rows[sp]:
                fh.write(json.dumps(row, ensure_ascii=False) + "\n")
        clusters_out = {
            rkey: dict(ck_map) for rkey, ck_map in sorted(clusters_idx[sp].items(), key=lambda x: int(x[0]))
        }
        (sp_dir / "clusters.json").write_text(
            json.dumps(clusters_out, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
        )
        with (sp_dir / "real_pairs.jsonl").open("w", encoding="utf-8") as fh:
            for row in real_pairs[sp]:
                fh.write(json.dumps(row, ensure_ascii=False) + "\n")

    assert r1_split_fps["train"].isdisjoint(r1_split_fps["val"])
    assert r1_split_fps["train"].isdisjoint(r1_split_fps["test"])
    assert r1_split_fps["val"].isdisjoint(r1_split_fps["test"])

    (rosters_dir / "splits.json").write_text(
        json.dumps(splits, sort_keys=True, indent=2) + "\n", encoding="utf-8"
    )
    manifest = {
        "min_elo": args.min_elo,
        "source_matches": len(match_files),
        "accepted_matches": split_counts,
        "unique_rosters": {sp: len(roster_rows[sp]) for sp in ("train", "val", "test")},
        "real_pairs": {sp: len(real_pairs[sp]) for sp in ("train", "val", "test")},
        "r1_fingerprints": {sp: len(r1_split_fps[sp]) for sp in ("train", "val", "test")},
        "created_at": dt.datetime.now(dt.timezone.utc).isoformat(),
    }
    manifest_path.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    log(
        f"rosters: done! matches={split_counts}, unique_rosters={manifest['unique_rosters']}, "
        f"real_pairs={manifest['real_pairs']}"
    )


def compute_rosters_sha256(rosters_dir: Path) -> str:
    h = hashlib.sha256()
    for rel in (
        "manifest.json",
        "splits.json",
        "train/rosters.jsonl",
        "train/clusters.json",
        "train/real_pairs.jsonl",
        "val/rosters.jsonl",
        "val/clusters.json",
        "val/real_pairs.jsonl",
        "test/rosters.jsonl",
        "test/clusters.json",
        "test/real_pairs.jsonl",
    ):
        p = rosters_dir / rel
        h.update(rel.encode("utf-8"))
        h.update(sha256_file(p).encode("utf-8"))
    return h.hexdigest()


# ---------------------------------------------------------------------------
# Subcommand 2: generate (real, cross, mutations, probes)
# ---------------------------------------------------------------------------

def _expand_layouts_if_needed(
    rpc: RpcClient, layouts: list[dict[str, Any]]
) -> list[dict[str, Any]]:
    """Populate `sub_effects` via `rpc convert` only for layouts releasing random-circle skills."""
    need_indices = [i for i, lay in enumerate(layouts) if needs_skill_expansion(lay)]
    if not need_indices:
        return layouts
    reqs = [
        ("convert", {"input": layout_to_state(layouts[i], 1), "to": "state", "expanded": True})
        for i in need_indices
    ]
    resps = rpc.call_many(reqs)
    out = list(layouts)
    for idx, resp in zip(need_indices, resps):
        if "result" in resp:
            out[idx] = merge_expanded_sub_effects(layouts[idx], resp["result"]["state"])
    return out


def _seed_seq(rng: random.Random, m: int) -> list[int]:
    """Sample `m` distinct non-zero positive 31-bit seeds."""
    seeds: list[int] = []
    seen = set()
    while len(seeds) < m:
        s = rng.randint(1, (1 << 31) - 1)
        if s not in seen:
            seen.add(s)
            seeds.append(s)
    return seeds


class _ShutdownFlag:
    def __init__(self) -> None:
        self.requested = False

    def trigger(self, signum: int, frame: Any) -> None:  # pragma: no cover
        self.requested = True
        log(f"received signal {signum}, stopping cleanly after current chunk...")


def _load_rosters_split(rosters_dir: Path, split: str) -> tuple[list[dict[str, Any]], dict[str, dict[str, Any]], list[dict[str, Any]]]:
    sp_dir = rosters_dir / split
    rosters_list: list[dict[str, Any]] = []
    rosters_by_id: dict[str, dict[str, Any]] = {}
    with (sp_dir / "rosters.jsonl").open("r", encoding="utf-8") as fh:
        for line in fh:
            row = json.loads(line)
            rosters_list.append(row)
            rosters_by_id[row["roster_id"]] = row
    pairs: list[dict[str, Any]] = []
    with (sp_dir / "real_pairs.jsonl").open("r", encoding="utf-8") as fh:
        for line in fh:
            pairs.append(json.loads(line))
    return rosters_list, rosters_by_id, pairs


def _write_bucket_atomic(
    out_path: Path,
    progress_path: Path,
    progress: dict[str, Any],
    bucket_key: str,
    writer_fn: Any,
    *,
    force_bucket: bool = False,
) -> int:
    if not force_bucket and out_path.exists() and progress.get("completed", {}).get(bucket_key):
        log(f"skip completed bucket {bucket_key}")
        return int(progress["completed"][bucket_key]["records"])
    part_path = out_path.with_name(out_path.name + ".part")
    if part_path.exists():
        part_path.unlink()
    count = 0
    with open_zst_write(part_path) as fh:
        count = writer_fn(fh)
    os.replace(part_path, out_path)
    progress.setdefault("completed", {})[bucket_key] = {
        "records": count,
        "sha256": sha256_file(out_path),
        "finished_at": dt.datetime.now(dt.timezone.utc).isoformat(),
    }
    progress_path.write_text(json.dumps(progress, indent=2) + "\n", encoding="utf-8")
    return count


def _log_skipped(skipped_fh: Any, bucket: str, reason: str, layout: dict[str, Any]) -> None:
    skipped_fh.write(
        json.dumps({"bucket": bucket, "reason": reason, "layout": layout}, ensure_ascii=False) + "\n"
    )
    skipped_fh.flush()


def cmd_generate(args: argparse.Namespace) -> None:
    root = Path(args.root).resolve()
    rosters_dir = root / "rosters"
    if not (rosters_dir / "manifest.json").exists():
        raise RuntimeError(f"missing {rosters_dir / 'manifest.json'}; run `rosters` first")
    replay_root = Path(args.replay_root).resolve()
    out_dir = root / f"outcome_{args.version}"
    out_dir.mkdir(parents=True, exist_ok=True)
    for sub in ("real/train", "real/val", "real/test", "cross/train", "cross/val", "cross/test",
                "mutations/train", "mutations/val", "mutations/test"):
        (out_dir / sub).mkdir(parents=True, exist_ok=True)

    shutdown = _ShutdownFlag()
    signal.signal(signal.SIGTERM, shutdown.trigger)
    signal.signal(signal.SIGINT, shutdown.trigger)

    rosters_sha = compute_rosters_sha256(rosters_dir)

    with RpcClient(args.mechcore, parallel=args.parallel, stderr_log=out_dir / "rpc.stderr.log") as rpc:
        catalog = rpc.catalog()
        cat_path = out_dir / "catalog.json"
        cat_path.write_text(json.dumps(catalog, sort_keys=True, indent=2) + "\n", encoding="utf-8")
        cat_sha = sha256_file(cat_path)
        game_build = catalog["build"]

        selectors = parse_bucket_selectors(getattr(args, "only", ""))
        full_reset = bool(args.force and not selectors)
        force_selected = bool(getattr(args, "rebuild", False) or (args.force and selectors))

        progress_path = out_dir / ".progress.json"
        if progress_path.exists() and not full_reset:
            progress = json.loads(progress_path.read_text(encoding="utf-8"))
            if progress.get("catalog_sha256") != cat_sha or progress.get("rosters_sha256") != rosters_sha:
                log("catalog/rosters changed since last run; resetting generation progress")
                progress = {"catalog_sha256": cat_sha, "rosters_sha256": rosters_sha, "completed": {}}
        else:
            progress = {"catalog_sha256": cat_sha, "rosters_sha256": rosters_sha, "completed": {}}
        progress_path.write_text(json.dumps(progress, indent=2) + "\n", encoding="utf-8")

        skipped_path = out_dir / "skipped.jsonl"
        skipped_mode = "w" if full_reset else "a"
        skipped_fh = skipped_path.open(skipped_mode, encoding="utf-8")

        m_seeds = int(args.seeds)

        # Keep base pool per split for mutations (reloaded cleanly from generated files if resumed).
        try:
            # 1. Generate `real/<split>/fights.jsonl.zst`
            for sp in ("train", "val", "test"):
                if shutdown.requested:
                    raise SystemExit(130)
                bucket_key = f"real/{sp}"
                if not bucket_selected(bucket_key, selectors):
                    continue
                _, _, real_pairs = _load_rosters_split(rosters_dir, sp)
                out_path = out_dir / "real" / sp / "fights.jsonl.zst"
                b_rng = bucket_rng(args.rng_seed, bucket_key)

                def write_real(
                    fh: Any,
                    _sp: str = sp,
                    _pairs: list[dict[str, Any]] = real_pairs,
                    _rng: random.Random = b_rng,
                ) -> int:
                    written = 0
                    match_cache: dict[str, str] = {}
                    chunk_size = 256
                    t_start = time.time()
                    for off in range(0, len(_pairs), chunk_size):
                        if shutdown.requested:
                            raise SystemExit(130)
                        chunk = _pairs[off : off + chunk_size]
                        conv_reqs = []
                        for pair in chunk:
                            rel = pair["match_relpath"]
                            if rel not in match_cache:
                                match_cache[rel] = (replay_root / rel).read_text(encoding="utf-8", errors="replace")
                            conv_reqs.append(
                                (
                                    "convert",
                                    {
                                        "input": match_cache[rel],
                                        "to": "state",
                                        "round": int(pair["round"]),
                                        "apply_actions": True,
                                        "expanded": True,
                                    },
                                )
                            )
                        conv_resps = rpc.call_many(conv_reqs)
                        sim_jobs: list[tuple[dict[str, Any], int]] = []
                        sim_meta: list[tuple[dict[str, Any], dict[str, Any], list[int]]] = []
                        for pair, resp in zip(chunk, conv_resps):
                            if "error" in resp:
                                _log_skipped(skipped_fh, bucket_key, resp["error"].get("message", "convert error"), pair)
                                continue
                            st = resp["result"]["state"]
                            lay = {
                                "kind": "layout",
                                "map_id": int(st.get("map_id", pair["map_id"])),
                                "round": int(pair["round"]),
                                "blue": state_side_to_layout_side(st["blue"], catalog, strip_history=False),
                                "red": state_side_to_layout_side(st["red"], catalog, strip_history=False),
                            }
                            # Include original seed first plus (m_seeds - 1) sampled seeds.
                            orig_s = int(st.get("seed", pair["seed"])) or 1
                            seeds = [orig_s]
                            while len(seeds) < m_seeds:
                                ns = _rng.randint(1, (1 << 31) - 1)
                                if ns not in seeds:
                                    seeds.append(ns)
                            for s in seeds:
                                sim_jobs.append((st, s))
                            sim_meta.append((pair, lay, seeds))

                        sim_resps = rpc.simulate_batch(sim_jobs)
                        cursor = 0
                        for pair, lay, seeds in sim_meta:
                            for s_idx, s in enumerate(seeds):
                                res = sim_resps[cursor]
                                cursor += 1
                                if not res["ok"]:
                                    _log_skipped(skipped_fh, bucket_key, res["error"], lay)
                                    continue
                                env = {
                                    "sample_id": f"{pair['pair_id']}_s{s_idx}",
                                    "split": _sp,
                                    "category": "real",
                                    "theme": None,
                                    "group_id": pair["pair_id"],
                                    "variant_role": None,
                                    "parent_sample_id": None,
                                    "mutation_op": None,
                                    "source_matches": [pair["match_id"]],
                                    "fight": assemble_fight_dict(lay, s, res["outcome"], res["tick"]),
                                }
                                fh.write(json.dumps(env, ensure_ascii=False) + "\n")
                                written += 1
                        if (off // chunk_size) % 4 == 0 or off + chunk_size >= len(_pairs):
                            dt_s = max(time.time() - t_start, 1e-6)
                            log(f"{bucket_key}: {min(off+chunk_size, len(_pairs))}/{len(_pairs)} layouts, {written} fights ({written/dt_s:.1f} fights/s)")
                    return written

                n_rec = _write_bucket_atomic(
                    out_path, progress_path, progress, bucket_key, write_real, force_bucket=force_selected
                )
                log(f"finished {bucket_key}: {n_rec} records")

            # 2. Generate `cross/<split>/fights.jsonl.zst`
            cross_quotas = {"train": int(args.cross_train), "val": int(args.cross_val), "test": int(args.cross_test)}
            for sp in ("train", "val", "test"):
                if shutdown.requested:
                    raise SystemExit(130)
                bucket_key = f"cross/{sp}"
                if not bucket_selected(bucket_key, selectors):
                    continue
                rosters_list, _, _ = _load_rosters_split(rosters_dir, sp)
                out_path = out_dir / "cross" / sp / "fights.jsonl.zst"
                quota = cross_quotas[sp]
                b_rng = bucket_rng(args.rng_seed, bucket_key)

                def write_cross(
                    fh: Any,
                    _sp: str = sp,
                    _rosters: list[dict[str, Any]] = rosters_list,
                    _quota: int = quota,
                    _rng: random.Random = b_rng,
                ) -> int:
                    by_tier_cluster: dict[str, dict[str, list[dict[str, Any]]]] = {
                        t: defaultdict(list) for t in ROUND_TIERS
                    }
                    side_hash_by_id: dict[str, str] = {}
                    for r in _rosters:
                        t = round_tier(int(r["round"]))
                        ck = json.dumps(r["cluster_key"])
                        side_hash_by_id[r["roster_id"]] = canonical_json_hash(r["layout_side"])
                        by_tier_cluster[t][ck].append(r)

                    use_count: Counter[str] = Counter()
                    side_use_count: Counter[str] = Counter()
                    deg_cap = int(args.degree_cap)
                    tier_order = ("R1", "R9+", "R2-R4", "R5-R8")
                    planned: list[tuple[str, dict[str, Any], list[str]]] = []
                    seen_pairs: set[tuple[str, str, int]] = set()

                    for t_idx, tier in enumerate(tier_order):
                        c_map = by_tier_cluster[tier]
                        avail_clusters = [ck for ck, items in c_map.items() if items]
                        if not avail_clusters:
                            continue
                        remaining_tiers = len(tier_order) - t_idx
                        remaining_quota = max(0, _quota - len(planned))
                        tier_target = remaining_quota if remaining_tiers <= 1 else max(1, remaining_quota // remaining_tiers)
                        weights = [math.sqrt(len(c_map[ck])) for ck in avail_clusters]
                        attempts = 0
                        tier_cnt = 0
                        while tier_cnt < tier_target and attempts < max(tier_target * 25, 500):
                            attempts += 1
                            if len(avail_clusters) >= 2 and _rng.random() < 0.70:
                                c1 = _rng.choices(avail_clusters, weights=weights, k=1)[0]
                                c2 = _rng.choices(avail_clusters, weights=weights, k=1)[0]
                                if c1 == c2:
                                    continue
                            else:
                                c1 = _rng.choices(avail_clusters, weights=weights, k=1)[0]
                                c2 = c1
                            cand_b = [
                                r
                                for r in c_map[c1]
                                if use_count[r["roster_id"]] < deg_cap
                                and side_use_count[side_hash_by_id[r["roster_id"]]] < deg_cap
                            ]
                            cand_r_all = [
                                r
                                for r in c_map[c2]
                                if use_count[r["roster_id"]] < deg_cap
                                and side_use_count[side_hash_by_id[r["roster_id"]]] < deg_cap
                            ]
                            if not cand_b or not cand_r_all:
                                continue
                            rb = _rng.choice(cand_b)
                            rb_round = int(rb["round"])
                            cand_r_same = [
                                r
                                for r in cand_r_all
                                if int(r["round"]) == rb_round and r["match_id"] != rb["match_id"]
                            ]
                            if cand_r_same:
                                rr = _rng.choice(cand_r_same)
                            elif rb_round >= 9:
                                cand_r_fallback = [r for r in cand_r_all if r["match_id"] != rb["match_id"]]
                                if not cand_r_fallback:
                                    continue
                                rr = _rng.choice(cand_r_fallback)
                            else:
                                continue
                            rnd = 1 if tier == "R1" else (max(rb_round, int(rr["round"])) if rb_round >= 9 else rb_round)
                            pkey = (rb["roster_id"], rr["roster_id"], rnd)
                            if pkey in seen_pairs:
                                continue
                            seen_pairs.add(pkey)
                            use_count[rb["roster_id"]] += 1
                            use_count[rr["roster_id"]] += 1
                            side_use_count[side_hash_by_id[rb["roster_id"]]] += 1
                            side_use_count[side_hash_by_id[rr["roster_id"]]] += 1
                            lay = strip_sub_effects({
                                "kind": "layout",
                                "map_id": 1021,
                                "round": max(1, rnd),
                                "blue": copy.deepcopy(rb["layout_side"]),
                                "red": copy.deepcopy(rr["layout_side"]),
                            })
                            gid = f"cross_{_sp}_{len(planned):06d}"
                            planned.append((gid, lay, sorted({rb["match_id"], rr["match_id"]})))
                            tier_cnt += 1

                    written = 0
                    chunk_size = 256
                    t_start = time.time()
                    for off in range(0, len(planned), chunk_size):
                        if shutdown.requested:
                            raise SystemExit(130)
                        chunk = planned[off : off + chunk_size]
                        expanded_lays = _expand_layouts_if_needed(rpc, [x[1] for x in chunk])
                        sim_jobs: list[tuple[dict[str, Any], int]] = []
                        sim_meta: list[tuple[str, dict[str, Any], list[str], list[int]]] = []
                        for (gid, _, srcs), lay in zip(chunk, expanded_lays):
                            st = layout_to_state(lay, 1)
                            seeds = _seed_seq(_rng, m_seeds)
                            for s in seeds:
                                sim_jobs.append((st, s))
                            sim_meta.append((gid, lay, srcs, seeds))
                        resps = rpc.simulate_batch(sim_jobs)
                        cursor = 0
                        for gid, lay, srcs, seeds in sim_meta:
                            for s_idx, s in enumerate(seeds):
                                res = resps[cursor]
                                cursor += 1
                                if not res["ok"]:
                                    _log_skipped(skipped_fh, bucket_key, res["error"], lay)
                                    continue
                                env = {
                                    "sample_id": f"{gid}_s{s_idx}",
                                    "split": _sp,
                                    "category": "cross",
                                    "theme": None,
                                    "group_id": gid,
                                    "variant_role": None,
                                    "parent_sample_id": None,
                                    "mutation_op": None,
                                    "source_matches": srcs,
                                    "fight": assemble_fight_dict(lay, s, res["outcome"], res["tick"]),
                                }
                                fh.write(json.dumps(env, ensure_ascii=False) + "\n")
                                written += 1
                        if (off // chunk_size) % 4 == 0 or off + chunk_size >= len(planned):
                            dt_s = max(time.time() - t_start, 1e-6)
                            log(f"{bucket_key}: {min(off+chunk_size, len(planned))}/{len(planned)} layouts, {written} fights ({written/dt_s:.1f} fights/s)")
                    return written

                n_rec = _write_bucket_atomic(
                    out_path, progress_path, progress, bucket_key, write_cross, force_bucket=force_selected
                )
                log(f"finished {bucket_key}: {n_rec} records")

            # 3. Generate `mutations/<split>/<theme>.jsonl.zst`
            mut_group_quotas = {
                "train": int(args.mut_groups_train),
                "val": int(args.mut_groups_val),
                "test": int(args.mut_groups_test),
            }
            n_variants = int(args.mut_variants)
            for sp in ("train", "val", "test"):
                selected_themes = [
                    t for t in THEMES if bucket_selected(f"mutations/{sp}/{t}", selectors)
                ]
                if not selected_themes:
                    continue
                need_base_pool = any(
                    force_selected
                    or not (
                        (out_dir / "mutations" / sp / f"{t}.jsonl.zst").exists()
                        and progress.get("completed", {}).get(f"mutations/{sp}/{t}")
                    )
                    for t in selected_themes
                )
                unit_weights: dict[str, float] = {}
                base_pools: dict[str, list[dict[str, Any]]] = {t: [] for t in ROUND_TIERS}
                if need_base_pool:
                    rosters_list, _, _ = _load_rosters_split(rosters_dir, sp)
                    # Compute inverse-frequency weights from rosters in this split.
                    unit_counts: Counter[str] = Counter()
                    for r in rosters_list:
                        for u in r["layout_side"].get("units") or []:
                            unit_counts[u["name"]] += 1
                    unit_weights = {
                        uname: 1.0 / math.sqrt(unit_counts.get(uname, 0) + 1.0)
                        for uname in catalog["units"]
                    }

                    # Load unique base layouts (one per group_id from real + cross) partitioned by round tier.
                    for cat_dir in (out_dir / "real" / sp / "fights.jsonl.zst", out_dir / "cross" / sp / "fights.jsonl.zst"):
                        if not cat_dir.exists():
                            continue
                        seen_gids: set[str] = set()
                        for rec in iter_zst_jsonl(cat_dir):
                            gid = rec["group_id"]
                            if gid in seen_gids:
                                continue
                            seen_gids.add(gid)
                            f = rec["fight"]
                            base_lay = strip_sub_effects({
                                "kind": "layout",
                                "map_id": int(f.get("map_id", 1021)),
                                "round": int(f["round"]),
                                "blue": {k: v for k, v in f["blue"].items() if k != "recovered"},
                                "red": {k: v for k, v in f["red"].items() if k != "recovered"},
                            })
                            # Ensure units are cleanly stripped for arbitrary cross-theme mutation.
                            for side_obj in (base_lay["blue"], base_lay["red"]):
                                for idx, u in enumerate(side_obj.get("units") or []):
                                    u.pop("source", None)
                                    u.pop("recordPosition", None)
                                    u.pop("recordRotated", None)
                                    u["index"] = idx
                            base_pools[round_tier(int(f["round"]))].append(
                                {
                                    "parent_sample_id": rec["sample_id"],
                                    "source_matches": rec["source_matches"],
                                    "layout": base_lay,
                                    "first_rec": rec,
                                }
                            )

                for theme in selected_themes:
                    if shutdown.requested:
                        raise SystemExit(130)
                    bucket_key = f"mutations/{sp}/{theme}"
                    out_path = out_dir / "mutations" / sp / f"{theme}.jsonl.zst"
                    g_quota = mut_group_quotas[sp]
                    b_rng = bucket_rng(args.rng_seed, bucket_key)

                    def write_theme(
                        fh: Any,
                        _sp: str = sp,
                        _theme: str = theme,
                        _g_quota: int = g_quota,
                        _pools: dict[str, list[dict[str, Any]]] = base_pools,
                        _uweights: dict[str, float] = unit_weights,
                        _rng: random.Random = b_rng,
                    ) -> int:
                        mut_fn = THEME_MUTATORS[_theme]
                        avail_tiers = [t for t in ROUND_TIERS if _pools[t]]
                        if not avail_tiers:
                            return 0
                        groups_planned: list[tuple[str, dict[str, Any], list[tuple[dict[str, Any], dict[str, Any]]]]] = []
                        g_per_tier = max(1, _g_quota // len(avail_tiers))
                        for t_i, tier in enumerate(avail_tiers):
                            pool = _pools[tier]
                            t_target = g_per_tier if t_i < len(avail_tiers) - 1 else (_g_quota - len(groups_planned))
                            for _ in range(t_target):
                                item = _rng.choice(pool)
                                variants: list[tuple[dict[str, Any], dict[str, Any]]] = []
                                seen_hashes = {compute_layout_hash(item["layout"])}
                                tries = 0
                                while len(variants) < n_variants and tries < n_variants * 8:
                                    tries += 1
                                    res = mut_fn(item["layout"], catalog, _rng, unit_weights=_uweights)
                                    if res is None:
                                        continue
                                    v_lay, mop = res
                                    vh = compute_layout_hash(v_lay)
                                    if vh in seen_hashes:
                                        continue
                                    seen_hashes.add(vh)
                                    variants.append((v_lay, mop))
                                if variants:
                                    gid = f"cf_{_sp}_{_theme}_{len(groups_planned):05d}"
                                    groups_planned.append((gid, item, variants))

                        written = 0
                        chunk_groups = 64
                        t_start = time.time()
                        for off in range(0, len(groups_planned), chunk_groups):
                            if shutdown.requested:
                                raise SystemExit(130)
                            g_chunk = groups_planned[off : off + chunk_groups]
                            all_lays: list[dict[str, Any]] = []
                            group_slices: list[tuple[str, dict[str, Any], list[tuple[int, dict[str, Any]]], list[int]]] = []
                            for gid, base_item, variants in g_chunk:
                                seeds = _seed_seq(_rng, m_seeds)  # Shared CRN across {L0, L1..Lm}
                                b_idx = len(all_lays)
                                all_lays.append(base_item["layout"])
                                v_indices = []
                                for v_lay, mop in variants:
                                    v_indices.append((len(all_lays), mop))
                                    all_lays.append(v_lay)
                                group_slices.append((gid, base_item, [(b_idx, None)] + [(vi, m) for vi, m in v_indices], seeds))

                            exp_lays = _expand_layouts_if_needed(rpc, all_lays)
                            sim_jobs: list[tuple[dict[str, Any], int]] = []
                            job_slices: list[tuple[str, dict[str, Any], int, dict[str, Any] | None, list[int], int]] = []
                            for gid, base_item, members, seeds in group_slices:
                                for mem_idx, (lay_pos, mop) in enumerate(members):
                                    lay = exp_lays[lay_pos]
                                    st = layout_to_state(lay, 1)
                                    start_pos = len(sim_jobs)
                                    for s in seeds:
                                        sim_jobs.append((st, s))
                                    job_slices.append((gid, base_item, mem_idx, mop, seeds, lay_pos))

                            sim_resps = rpc.simulate_batch(sim_jobs)
                            cursor = 0
                            # Group results per gid; keep variants only when base + variant pass all M seeds (CRN intact).
                            by_gid_res: dict[str, list[tuple[int, dict[str, Any] | None, list[int], dict[str, Any], list[dict[str, Any]]]]] = defaultdict(list)
                            base_lookup: dict[str, dict[str, Any]] = {}
                            for gid, base_item, mem_idx, mop, seeds, lay_pos in job_slices:
                                base_lookup[gid] = base_item
                                mem_resps = sim_resps[cursor : cursor + len(seeds)]
                                cursor += len(seeds)
                                by_gid_res[gid].append((mem_idx, mop, seeds, exp_lays[lay_pos], mem_resps))

                            for gid, mem_list in by_gid_res.items():
                                base_item = base_lookup[gid]
                                base_entry = mem_list[0]
                                base_ok = all(r["ok"] for r in base_entry[4])
                                if not base_ok:
                                    bad_r = next(r["error"] for r in base_entry[4] if not r["ok"])
                                    _log_skipped(skipped_fh, bucket_key, f"base failed: {bad_r}", base_entry[3])
                                    continue
                                valid_variants = []
                                for mem_idx, mop, seeds, v_lay, mem_resps in mem_list[1:]:
                                    if all(r["ok"] for r in mem_resps):
                                        valid_variants.append((mem_idx, mop, seeds, v_lay, mem_resps))
                                    else:
                                        bad_r = next(r["error"] for r in mem_resps if not r["ok"])
                                        _log_skipped(skipped_fh, bucket_key, bad_r, v_lay)
                                if not valid_variants:
                                    continue
                                # Emit base M records + valid variant M records (all sharing CRN seeds).
                                _, _, b_seeds, b_lay, b_resps = base_entry
                                for s_idx, (s, r) in enumerate(zip(b_seeds, b_resps)):
                                    env = {
                                        "sample_id": f"{gid}_base_s{s_idx}",
                                        "split": _sp,
                                        "category": "mutation",
                                        "theme": _theme,
                                        "group_id": gid,
                                        "variant_role": "base",
                                        "parent_sample_id": base_item["parent_sample_id"],
                                        "mutation_op": None,
                                        "source_matches": base_item["source_matches"],
                                        "fight": assemble_fight_dict(b_lay, s, r["outcome"], r["tick"]),
                                    }
                                    fh.write(json.dumps(env, ensure_ascii=False) + "\n")
                                    written += 1
                                for mem_idx, mop, seeds, v_lay, mem_resps in valid_variants:
                                    for s_idx, (s, r) in enumerate(zip(seeds, mem_resps)):
                                        env = {
                                            "sample_id": f"{gid}_v{mem_idx}_s{s_idx}",
                                            "split": _sp,
                                            "category": "mutation",
                                            "theme": _theme,
                                            "group_id": gid,
                                            "variant_role": "mutant",
                                            "parent_sample_id": base_item["parent_sample_id"],
                                            "mutation_op": mop,
                                            "source_matches": base_item["source_matches"],
                                            "fight": assemble_fight_dict(v_lay, s, r["outcome"], r["tick"]),
                                        }
                                        fh.write(json.dumps(env, ensure_ascii=False) + "\n")
                                        written += 1
                            if (off // chunk_groups) % 4 == 0 or off + chunk_groups >= len(groups_planned):
                                dt_s = max(time.time() - t_start, 1e-6)
                                log(f"{bucket_key}: {min(off+chunk_groups, len(groups_planned))}/{len(groups_planned)} groups, {written} fights ({written/dt_s:.1f} fights/s)")
                        return written

                    n_rec = _write_bucket_atomic(
                        out_path, progress_path, progress, bucket_key, write_theme, force_bucket=force_selected
                    )
                    log(f"finished {bucket_key}: {n_rec} records")

            # 4. Generate `mutations/test/probes.jsonl.zst`
            probe_key = "mutations/test/probes"
            probe_path = out_dir / "mutations" / "test" / "probes.jsonl.zst"
            if bucket_selected(probe_key, selectors):
                b_rng = bucket_rng(args.rng_seed, probe_key)

                def write_probes(fh: Any, _rng: random.Random = b_rng) -> int:
                    probes = build_minimal_probes()
                    lays = _expand_layouts_if_needed(rpc, [p[3] for p in probes])
                    seeds_by_group: dict[str, list[int]] = {}
                    sim_jobs: list[tuple[dict[str, Any], int]] = []
                    meta: list[tuple[str, str, dict[str, Any], dict[str, Any], list[int]]] = []
                    for (gid, role, mop, _), lay in zip(probes, lays):
                        if gid not in seeds_by_group:
                            seeds_by_group[gid] = _seed_seq(_rng, m_seeds)
                        seeds = seeds_by_group[gid]
                        st = layout_to_state(lay, 1)
                        for s in seeds:
                            sim_jobs.append((st, s))
                        meta.append((gid, role, mop, lay, seeds))
                    resps = rpc.simulate_batch(sim_jobs)
                    cursor = 0
                    written = 0
                    for gid, role, mop, lay, seeds in meta:
                        for s_idx, s in enumerate(seeds):
                            r = resps[cursor]
                            cursor += 1
                            if not r["ok"]:
                                raise RuntimeError(f"minimal probe {gid}/{role} failed: {r['error']}")
                            env = {
                                "sample_id": f"{gid}_{role}_s{s_idx}",
                                "split": "test",
                                "category": "probe",
                                "theme": None,
                                "group_id": gid,
                                "variant_role": "probe",
                                "parent_sample_id": None,
                                "mutation_op": mop,
                                "source_matches": [],
                                "fight": assemble_fight_dict(lay, s, r["outcome"], r["tick"]),
                            }
                            fh.write(json.dumps(env, ensure_ascii=False) + "\n")
                            written += 1
                    return written

                n_rec = _write_bucket_atomic(
                    probe_path, progress_path, progress, probe_key, write_probes, force_bucket=force_selected
                )
                log(f"finished {probe_key}: {n_rec} records")

        finally:
            skipped_fh.close()

    # Finalize `outcome_<version>/manifest.json`
    bucket_counts = {k: v["records"] for k, v in sorted(progress.get("completed", {}).items())}
    manifest = {
        "datatype": DATATYPE,
        "datatype_version": DATATYPE_VERSION,
        "game_build": game_build,
        "catalog_sha256": cat_sha,
        "rosters_sha256": rosters_sha,
        "seeds_per_layout": m_seeds,
        "degree_cap": int(args.degree_cap),
        "buckets": bucket_counts,
        "total_records": sum(bucket_counts.values()),
        "generated_at": dt.datetime.now(dt.timezone.utc).isoformat(),
    }
    (out_dir / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    log(f"generate: complete! total_records={manifest['total_records']} -> {out_dir}")


# ---------------------------------------------------------------------------
# Subcommand 3: audit
# ---------------------------------------------------------------------------

def cmd_audit(args: argparse.Namespace) -> None:
    root = Path(args.root).resolve()
    rosters_dir = root / "rosters"
    out_dir = root / f"outcome_{args.version}"
    manifest_path = out_dir / "manifest.json"
    if not manifest_path.exists():
        raise RuntimeError(f"missing {manifest_path}")
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    cat_path = out_dir / "catalog.json"
    catalog = json.loads(cat_path.read_text(encoding="utf-8"))

    # Assertion 4: version & checksum closure
    actual_cat_sha = sha256_file(cat_path)
    actual_rosters_sha = compute_rosters_sha256(rosters_dir)
    if manifest.get("catalog_sha256") != actual_cat_sha:
        raise AssertionError("manifest catalog_sha256 mismatch")
    if manifest.get("rosters_sha256") != actual_rosters_sha:
        raise AssertionError("manifest rosters_sha256 mismatch")
    if manifest.get("game_build") != catalog.get("build"):
        raise AssertionError("manifest game_build mismatch vs catalog.json")
    skipped_exists = (out_dir / "skipped.jsonl").exists()

    # Load all .jsonl.zst paths in outcome_<version>/
    zst_files = sorted(out_dir.rglob("*.jsonl.zst"))
    if not zst_files:
        raise AssertionError(f"no .jsonl.zst files found under {out_dir}")

    matches_by_split: dict[str, set[str]] = {"train": set(), "val": set(), "test": set()}
    r1_fps_by_split: dict[str, set[str]] = {"train": set(), "val": set(), "test": set()}
    cross_side_groups: dict[str, set[str]] = defaultdict(set)  # (split:side_hash) -> {group_id}
    reservoir: list[dict[str, Any]] = []
    rng = random.Random(args.rng_seed + 99)
    total_records = 0
    sample_k = int(args.verify_samples)

    for zf in zst_files:
        for rec in iter_zst_jsonl(zf):
            sp = rec["split"]
            for m in rec.get("source_matches") or []:
                matches_by_split[sp].add(m)
            f = rec["fight"]
            if int(f["round"]) == 1 and rec["category"] in ("real", "cross"):
                r1_fps_by_split[sp].add(compute_r1_fingerprint(f["blue"]))
                r1_fps_by_split[sp].add(compute_r1_fingerprint(f["red"]))
            if rec["category"] == "cross":
                for sname in ("blue", "red"):
                    sh = f"{sp}:{canonical_json_hash(f[sname])}"
                    cross_side_groups[sh].add(rec["group_id"])

            total_records += 1
            if len(reservoir) < sample_k:
                reservoir.append(rec)
            else:
                j = rng.randrange(total_records)
                if j < sample_k:
                    reservoir[j] = rec

    # Assertion 1: zero match_id cross-split leakage
    m_inter = {
        "train_val": sorted(matches_by_split["train"] & matches_by_split["val"]),
        "train_test": sorted(matches_by_split["train"] & matches_by_split["test"]),
        "val_test": sorted(matches_by_split["val"] & matches_by_split["test"]),
    }
    if any(m_inter.values()):
        raise AssertionError(f"match_id leakage across splits: { {k: len(v) for k, v in m_inter.items()} }")

    # Assertion 2: zero R1 fingerprint cross-split leakage
    r1_inter = {
        "train_val": len(r1_fps_by_split["train"] & r1_fps_by_split["val"]),
        "train_test": len(r1_fps_by_split["train"] & r1_fps_by_split["test"]),
        "val_test": len(r1_fps_by_split["val"] & r1_fps_by_split["test"]),
    }
    if any(r1_inter.values()):
        raise AssertionError(f"R1 fingerprint leakage across splits: {r1_inter}")

    # Assertion 3: single-side reuse cap in cross/
    deg_cap = int(manifest.get("degree_cap", args.degree_cap))
    max_cross_deg = max((len(gids) for gids in cross_side_groups.values()), default=0)
    if max_cross_deg > deg_cap:
        raise AssertionError(f"cross roster degree {max_cross_deg} exceeds degree_cap {deg_cap}")

    # Assertion 5: `mechcore verify` on >=50 sampled fights (or all if total < 50)
    verify_failures: list[dict[str, Any]] = []
    verified_count = 0
    with tempfile.TemporaryDirectory() as td:
        tmp_paths: list[tuple[str, Path]] = []
        for idx, rec in enumerate(reservoir):
            p = Path(td) / f"sample_{idx:03d}.yaml"
            p.write_text(fight_to_verify_yaml(rec["fight"]), encoding="utf-8")
            tmp_paths.append((rec["sample_id"], p))
        if tmp_paths:
            def _verify_one(item: tuple[str, Path]) -> tuple[str, dict[str, Any]]:
                sid, p = item
                cp = subprocess.run(
                    [str(args.mechcore), "verify", str(p)],
                    capture_output=True,
                    text=True,
                )
                lines = [l for l in cp.stdout.splitlines() if l.strip()]
                if not lines:
                    raise RuntimeError(f"mechcore verify returned no output for {sid}: {cp.stderr.strip()}")
                return sid, json.loads(lines[0])

            workers = min(32, max(1, int(args.parallel)))
            with ThreadPoolExecutor(max_workers=workers) as ex:
                for sid, rep in ex.map(_verify_one, tmp_paths):
                    verified_count += 1
                    if not rep.get("valid") or rep.get("differences"):
                        verify_failures.append({"sample_id": sid, "report": rep})
            if verified_count != len(tmp_paths):
                raise RuntimeError(
                    f"mechcore verify returned {verified_count}/{len(tmp_paths)} reports"
                )
    if verify_failures:
        raise AssertionError(f"{len(verify_failures)} sampled fights failed mechcore verify: {verify_failures[:3]}")

    report = {
        "passed": True,
        "total_records": total_records,
        "skipped_log_present": skipped_exists,
        "checksums_matched": True,
        "match_overlap": m_inter,
        "r1_fingerprint_overlap": r1_inter,
        "max_cross_side_degree": max_cross_deg,
        "degree_cap": deg_cap,
        "verify_checked": verified_count,
        "verify_failures": len(verify_failures),
        "audited_at": dt.datetime.now(dt.timezone.utc).isoformat(),
    }
    (out_dir / "audit_report.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    log(
        f"audit: PASSED! records={total_records}, max_cross_deg={max_cross_deg}/{deg_cap}, "
        f"verified={verified_count}/{len(reservoir)} (0 failures)"
    )


# ---------------------------------------------------------------------------
# Subcommand 4: run
# ---------------------------------------------------------------------------

def cmd_run(args: argparse.Namespace) -> None:
    cmd_rosters(args)
    cmd_generate(args)
    cmd_audit(args)


# ---------------------------------------------------------------------------
# Subcommand 5: service (systemd --user management)
# ---------------------------------------------------------------------------

def _unit_path() -> Path:
    return Path.home() / ".config" / "systemd" / "user" / SERVICE_NAME


def _systemctl_user(*cmd_args: str, check: bool = True) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["systemctl", "--user", *cmd_args],
        text=True,
        check=check,
    )


def cmd_service(args: argparse.Namespace) -> None:
    action = args.action
    unit_file = _unit_path()
    root = Path(args.root).resolve()
    log_path = root / f"outcome_{args.version}" / "service.log"

    if action == "install":
        unit_file.parent.mkdir(parents=True, exist_ok=True)
        log_path.parent.mkdir(parents=True, exist_ok=True)
        exec_args = [
            sys.executable,
            str(Path(__file__).resolve()),
            "run",
            "--root", str(root),
            "--replay-root", str(Path(args.replay_root).resolve()),
            "--mechcore", str(Path(args.mechcore).resolve()),
            "--version", str(args.version),
            "--parallel", str(args.parallel),
            "--seeds", str(args.seeds),
            "--min-elo", str(args.min_elo),
            "--rng-seed", str(args.rng_seed),
            "--cross-train", str(args.cross_train),
            "--cross-val", str(args.cross_val),
            "--cross-test", str(args.cross_test),
            "--degree-cap", str(args.degree_cap),
            "--mut-groups-train", str(args.mut_groups_train),
            "--mut-groups-val", str(args.mut_groups_val),
            "--mut-groups-test", str(args.mut_groups_test),
            "--mut-variants", str(args.mut_variants),
            "--verify-samples", str(args.verify_samples),
        ]
        if getattr(args, "only", ""):
            exec_args.extend(["--only", args.only])
        if getattr(args, "rebuild", False):
            exec_args.append("--rebuild")
        if args.smoke:
            exec_args.append("--smoke")
        unit_content = f"""[Unit]
Description=Mechcore Combat Outcome Dataset Generation & Audit
After=default.target

[Service]
Type=simple
WorkingDirectory={REPO_ROOT}
Environment=PYTHONUNBUFFERED=1
ExecStart={shlex.join(exec_args)}
Restart=on-failure
RestartSec=10
Nice=10
KillMode=control-group
StandardOutput=append:{log_path}
StandardError=append:{log_path}

[Install]
WantedBy=default.target
"""
        unit_file.write_text(unit_content, encoding="utf-8")
        _systemctl_user("daemon-reload")
        if args.enable:
            _systemctl_user("enable", SERVICE_NAME)
        log(f"installed systemd user unit: {unit_file}")
        return

    if action in ("start", "stop", "restart"):
        _systemctl_user(action, SERVICE_NAME)
        return

    if action == "status":
        _systemctl_user("status", SERVICE_NAME, "--no-pager", check=False)
        return

    if action == "logs":
        if log_path.exists():
            lines = log_path.read_text(encoding="utf-8", errors="replace").splitlines()
            print("\n".join(lines[-args.lines :]))
        else:
            subprocess.run(["journalctl", "--user", "-u", SERVICE_NAME, "-n", str(args.lines), "--no-pager"], check=False)
        return

    raise ValueError(f"unknown service action: {action}")


def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(description="Combat Outcome dataset generator & service manager")
    common = argparse.ArgumentParser(add_help=False)
    common.add_argument("--root", default=str(REPO_ROOT / "work" / "datasets"))
    common.add_argument("--replay-root", default=str(default_replay_root()))
    common.add_argument("--mechcore", default=str(REPO_ROOT / "target" / "release" / "mechcore"))
    common.add_argument("--version", default="v1")
    common.add_argument("--parallel", type=int, default=64)
    common.add_argument("--seeds", type=int, default=8)
    common.add_argument("--min-elo", type=int, default=1600)
    common.add_argument("--rng-seed", type=int, default=20260401)
    common.add_argument("--max-matches", type=int, default=0)
    common.add_argument("--cross-train", type=int, default=25000)
    common.add_argument("--cross-val", type=int, default=2500)
    common.add_argument("--cross-test", type=int, default=2500)
    common.add_argument("--degree-cap", type=int, default=16)
    common.add_argument("--mut-groups-train", type=int, default=600)
    common.add_argument("--mut-groups-val", type=int, default=60)
    common.add_argument("--mut-groups-test", type=int, default=60)
    common.add_argument("--mut-variants", type=int, default=4)
    common.add_argument("--verify-samples", type=int, default=60)
    common.add_argument("--only", default="", help="Comma-separated bucket keys, prefixes, or globs (e.g. cross/train,mutations/*/battle_skill)")
    common.add_argument("--rebuild", action="store_true", help="Force rebuild of selected buckets without resetting other completed buckets")
    common.add_argument("--force", action="store_true")
    common.add_argument("--smoke", action="store_true", help="Use tiny quotas for fast end-to-end smoke check")

    sub = p.add_subparsers(dest="command", required=True)
    sub.add_parser("rosters", parents=[common], help="Extract rosters, clusters, and zero-leak splits")
    sub.add_parser("generate", parents=[common], help="Simulate real/cross/mutations/probes via rpc")
    sub.add_parser("audit", parents=[common], help="Run all 5 offline integrity assertions")
    sub.add_parser("run", parents=[common], help="Run rosters -> generate -> audit end-to-end")

    sp_srv = sub.add_parser("service", parents=[common], help="Manage user systemd background service")
    sp_srv.add_argument("action", choices=("install", "start", "stop", "restart", "status", "logs"))
    sp_srv.add_argument("--enable", action="store_true")
    sp_srv.add_argument("--lines", type=int, default=40)
    return p


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    if args.smoke:
        args.max_matches = args.max_matches or 150
        args.cross_train = 40
        args.cross_val = 10
        args.cross_test = 10
        args.mut_groups_train = 4
        args.mut_groups_val = 2
        args.mut_groups_test = 2
        args.mut_variants = 2
        args.seeds = 4
        args.verify_samples = 50

    dispatch = {
        "rosters": cmd_rosters,
        "generate": cmd_generate,
        "audit": cmd_audit,
        "run": cmd_run,
        "service": cmd_service,
    }
    dispatch[args.command](args)
    return 0


if __name__ == "__main__":
    sys.exit(main())
