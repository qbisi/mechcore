"""Delegate `mct probe query` to the `mechcore-tools` Rust binary."""

from __future__ import annotations

import subprocess
import sys

from .. import env

USAGE = """\
usage: mct probe query [<recording.mcfr> | <probe-dir>]
                       [--probes [<alias>=]<dir>]...
                       (--sql <sql> | --sql-file <path> | --schema)
                       [--param <name=value>]...
                       [--allow-hash-mismatch]
                       [--format text|json|yaml]

Query pure MCFR recordings joined with sidecar `<stem>.probes/` directories
(or standalone probe directories) via `mechcore-tools probe query`.
"""


def main(argv: list[str] | None = None) -> int:
    raw_argv = list(sys.argv[1:] if argv is None else argv)
    if raw_argv and raw_argv[0] in ("-h", "--help"):
        print(USAGE, end="")
        raise SystemExit(0)

    binary = env.tools_bin()
    if not binary.is_file():
        print(
            f"mct probe query: mechcore-tools binary not found at {binary}\n"
            "Build it with `cargo build --manifest-path mechcore-tools/Cargo.toml --release` "
            "or set MECHCORE_TOOLS_BIN.",
            file=sys.stderr,
        )
        return 5

    result = subprocess.run([str(binary), "probe", "query", *raw_argv], check=False)
    return result.returncode


if __name__ == "__main__":
    raise SystemExit(main())
