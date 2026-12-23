#!/usr/bin/env python3
"""Extract what a travelling unit's arrival takes (`super_deployment.json`).

    python3 scripts/extract/extract-super-deployment.py [--build BUILD] [--check]

The two numbers are `Config`'s, read through `scripts/build_data.py`:
`superDeploymentTravelTime`, the whole seconds a side's travelling units take
to arrive, and `superDeploymentLifeRate`, the share of its life a travelling
unit starts with. `docs/rules/super_deployment.md` states what they mean.
The rate is the FPoint raw integer the build stores.
"""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(Path(__file__).resolve().parent))
import build_data  # noqa: E402
import catalog_metadata  # noqa: E402


def render():
    config = build_data.level0("Config")
    return catalog_metadata.dump_staging({
        "schema": "mechcore.super_deployment",
        "travel_time": config["superDeploymentTravelTime"],
        "life_rate": config["superDeploymentLifeRate"]["m_rawValue"],
    })


def main():
    arguments = build_data.arguments(__doc__, lambda parser: parser.add_argument("--check", action="store_true"))
    output = catalog_metadata.extract_dir() / "super_deployment.json"
    written = render()
    if arguments.check:
        if not output.exists() or output.read_text(encoding="utf-8") != written:
            sys.exit(f"{output} differs from the build's export")
        print("super deployment agrees byte for byte")
    else:
        output.parent.mkdir(parents=True, exist_ok=True)
        output.write_text(written, encoding="utf-8")
        print(f"super deployment -> {output}")


if __name__ == "__main__":
    main()
