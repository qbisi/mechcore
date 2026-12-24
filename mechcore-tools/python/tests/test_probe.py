"""Unit tests for `mct probe query` dispatch and binary error handling."""

from __future__ import annotations

import contextlib
import io
import os
import stat
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from mct import cli
from mct.probe import query as probe_query


class ProbeQueryTest(unittest.TestCase):
    def test_help_prints_usage_and_exits_zero(self) -> None:
        buf = io.StringIO()
        with contextlib.redirect_stdout(buf):
            with self.assertRaises(SystemExit) as ctx:
                cli.main(["probe", "query", "--help"])
        self.assertEqual(ctx.exception.code, 0)
        self.assertIn("mechcore-tools probe query", buf.getvalue())

    def test_missing_binary_reports_helpful_error(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            missing = Path(tmp) / "no-such-mechcore-tools"
            err = io.StringIO()
            with (
                mock.patch.dict(os.environ, {"MECHCORE_TOOLS_BIN": str(missing)}),
                contextlib.redirect_stderr(err),
            ):
                rc = cli.main(["probe", "query", "--schema", "recording.mcfr"])
            self.assertEqual(rc, 5)
            msg = err.getvalue()
            self.assertIn("not found", msg)
            self.assertIn("cargo build --manifest-path mechcore-tools/Cargo.toml --release", msg)

    def test_delegates_arguments_and_exit_code_to_tools_bin(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            stub = Path(tmp) / "mechcore-tools"
            log = Path(tmp) / "args.txt"
            stub.write_text(
                f"#!/bin/sh\nprintf '%s\\n' \"$@\" > {log!s}\nexit 0\n",
                encoding="utf-8",
            )
            stub.chmod(stub.stat().st_mode | stat.S_IXUSR)
            with mock.patch.dict(os.environ, {"MECHCORE_TOOLS_BIN": str(stub)}):
                rc = cli.main(
                    [
                        "probe",
                        "query",
                        "fight.mcfr",
                        "--probes",
                        "sim=sim.probes",
                        "--sql",
                        "SELECT 1",
                        "--format",
                        "json",
                    ]
                )
            self.assertEqual(rc, 0)
            self.assertEqual(
                log.read_text(encoding="utf-8").splitlines(),
                [
                    "probe",
                    "query",
                    "fight.mcfr",
                    "--probes",
                    "sim=sim.probes",
                    "--sql",
                    "SELECT 1",
                    "--format",
                    "json",
                ],
            )

    def test_propagates_nonzero_exit_code(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            stub = Path(tmp) / "mechcore-tools"
            stub.write_text("#!/bin/sh\nexit 3\n", encoding="utf-8")
            stub.chmod(stub.stat().st_mode | stat.S_IXUSR)
            with mock.patch.dict(os.environ, {"MECHCORE_TOOLS_BIN": str(stub)}):
                rc = probe_query.main(["fight.mcfr", "--sql", "SELECT 1"])
            self.assertEqual(rc, 3)


if __name__ == "__main__":
    unittest.main()
