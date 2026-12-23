#!/usr/bin/env python3
"""Print a default technology loadout from the current build's replay corpus.

Run: python3 mechcore-tools/scripts/corpus/default-loadout.py <corpus-root>
Redirect stdout to crates/engine/default-loadout.yaml to update the preset.
The corpus root is a mechcore-replay checkout, with matches/ and tournaments/.
Only headers matching GAME_VERSION count. Each match contributes each side
once, regardless of repeated spectator captures or tournament appearances.
Technologies are ranked by loadout appearances, not combat activations; ties
use ascending technology ID. War Factory, Abyss and Mountain get six choices,
other units four. Output follows the document's unit and technology ID order.
Counts go to stderr so the measurement can be kept with the change's evidence.
"""

import argparse
from collections import Counter, defaultdict
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[3]
if str(ROOT / "scripts") not in sys.path:
    sys.path.insert(0, str(ROOT / "scripts"))
if str(Path(__file__).resolve().parents[1]) not in sys.path:
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
if str(Path(__file__).resolve().parent) not in sys.path:
    sys.path.insert(0, str(Path(__file__).resolve().parent))
import build_data  # noqa: E402
import mechcore_rpc  # noqa: E402
import replay  # noqa: E402


def decode_loadout(raw, full):
    if raw == "full":
        return full
    if isinstance(raw, dict):
        return raw
    raise ValueError(f"unsupported tech_loadout format: {raw!r}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("corpus", type=Path)
    parser.add_argument("--mechcore", type=Path)
    args = parser.parse_args()
    version = build_data.configured_build()
    catalog = build_data.load_catalog()
    full = {
        unit: [
            tech_name
            for _, tech_name in sorted((tech["id"], tech_name) for tech_name, tech in techs.items())
        ]
        for unit, techs in catalog["technologies"].items()
    }
    counts = defaultdict(Counter)
    seen = set()
    binary = mechcore_rpc.find_binary(args.mechcore)
    with mechcore_rpc.MechcoreRpc(binary) as rpc:
        for path in sorted([*args.corpus.glob("matches/**/*.yaml"), *args.corpus.glob("tournaments/**/*.yaml")]):
            text = path.read_text(encoding="utf-8")
            kind, build = replay.header_fields(text)
            if kind != "match" or build != version:
                continue
            identity = re.sub(r"-r\d+$", "", path.stem)
            if identity in seen:
                continue
            seen.add(identity)
            match = rpc.convert(text, "match")["match"]["header"]
            for side in ("blue", "red"):
                loadout = decode_loadout(match[side]["tech_loadout"], full)
                for unit, technologies in loadout.items():
                    counts[unit].update(set(technologies))
    if not seen:
        raise ValueError("the corpus holds no matches for GAME_VERSION")
    rows = []
    ordered_units = sorted(
        (
            (int(catalog["units"][name]["id"]), name, techs)
            for name, techs in catalog["technologies"].items()
            if name in catalog["units"]
        ),
        key=lambda row: row[0],
    )
    for _, name, techs in ordered_units:
        by_id = {int(spec["id"]): tech_name for tech_name, spec in techs.items()}
        ranked = sorted(by_id, key=lambda tech: (-counts[name][by_id[tech]], tech))
        slots = int(catalog["units"][name]["research_limit"])
        chosen = sorted(ranked[:slots])
        if len(chosen) != slots or any(not counts[name][by_id[tech]] for tech in chosen):
            raise ValueError(f"not enough observed technologies for {name}")
        rows.append(f"{name}: [{', '.join(by_id[tech] for tech in chosen)}]")
        print(f"{name}: " + ", ".join(f"{by_id[tech]}={counts[name][by_id[tech]]}" for tech in chosen), file=sys.stderr)
    print(f"{len(seen)} matches, {2 * len(seen)} player loadouts", file=sys.stderr)
    print("# Default match loadout, ranked from replay player choices.")
    print("\n".join(rows))


if __name__ == "__main__":
    main()
