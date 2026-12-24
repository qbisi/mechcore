"""Convert a local native replay archive of one version into match documents.

Native `.grbr` files remain in `mechcore-replay`'s earlier Git history (or local
research directories), while new collected match documents live under
`matches/<version>/` and `tournaments/<date>-<region>/` in `work/replay/`.
Pass `--replay-dir <dir>` to convert local `.grbr` inputs with
``mechcore convert --to match`` into `--match-dir` (default: ``work/match/<version>/``).
A replay the converter refuses fails the run, and each converted match is
round-tripped back to GRBR and re-converted to verify byte-identical idempotence.

Run from the repository root after a release build:

    cargo build --release -p mechcore
    mct corpus export --replay-dir <grbr-dir>
"""

from __future__ import annotations

import argparse
from pathlib import Path
import subprocess
import sys
import tempfile

from .. import build_data, env
from . import replay, rpc as mechcore_rpc


def parse_arguments(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("--mechcore", type=Path, default=None)
    parser.add_argument("--version", help="the game version to convert (default: this checkout's)")
    parser.add_argument(
        "--replay-dir",
        type=Path,
        help="directory of local .grbr replays (default: work/replay/replays/<version>)",
    )
    parser.add_argument(
        "--match-dir",
        type=Path,
        help="where the documents go (default: work/match/<version>)",
    )
    return parser.parse_args(argv)


def round_trip(executable: Path, root: Path, match_doc: Path) -> str | None:
    """Writes a match back as a replay and converts that again; answers what
    went wrong, or nothing when the second document is the first."""
    with tempfile.TemporaryDirectory() as scratch:
        replay = Path(scratch) / "written.grbr"
        again = Path(scratch) / "again.yaml"
        pack = mechcore_rpc.pack_args()
        for command in (
            [str(executable), *pack, "convert", str(match_doc), "--to", "grbr", str(replay), "--force"],
            [str(executable), *pack, "convert", str(replay), "--to", "match", str(again), "--force"],
        ):
            step = subprocess.run(command, cwd=root, text=True, capture_output=True, check=False)
            if step.returncode != 0:
                return step.stderr.strip() or step.stdout.strip()
        if again.read_bytes() != match_doc.read_bytes():
            return "the match converted back differs from the match written"
    return None


def main(argv: list[str] | None = None) -> int:
    args = parse_arguments(argv)
    root = env.data_root()
    work = env.work_root()
    executable = env.mechcore_bin(args.mechcore).resolve()
    version = args.version or build_data.configured_build()
    corpus = (args.replay_dir or (work / "replay" / "replays" / version)).resolve()
    match_dir = (args.match_dir or (work / "match" / version)).resolve()
    if not executable.is_file():
        print(f"mechcore executable does not exist: {executable}", file=sys.stderr)
        return 2
    sources = sorted(corpus.glob("*.grbr"))
    if not sources:
        print(f"no .grbr replays in {corpus}; pass --replay-dir <dir>", file=sys.stderr)
        return 2

    match_dir.mkdir(parents=True, exist_ok=True)
    refused = []
    for index, source in enumerate(sources, 1):
        print(f"[{index}/{len(sources)}] {source.name}", flush=True)
        match_doc = match_dir / f"{source.stem}.yaml"
        converted = subprocess.run(
            [
                str(executable),
                *mechcore_rpc.pack_args(),
                "convert",
                str(source),
                "--to",
                "match",
                str(match_doc),
                "--force",
            ],
            cwd=root,
            text=True,
            capture_output=True,
            check=False,
        )
        if converted.returncode != 0 or not match_doc.is_file():
            refused.append(source.name)
            print(f"  refused: {converted.stderr.strip() or converted.stdout.strip()}", flush=True)
            continue
        try:
            replay.anonymize_match(match_doc)
        except (OSError, RuntimeError) as error:
            refused.append(source.name)
            print(f"  anonymization failed: {error}", flush=True)
            continue
        problem = round_trip(executable, root, match_doc)
        if problem:
            refused.append(source.name)
            print(f"  does not round-trip: {problem}", flush=True)

    print(f"{len(sources) - len(refused)}/{len(sources)} replays converted and round-trip")
    return 1 if refused else 0


if __name__ == "__main__":
    raise SystemExit(main())
