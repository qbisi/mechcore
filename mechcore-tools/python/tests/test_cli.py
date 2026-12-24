"""Unit tests for `mct.cli` dispatch, help output, and `--data-root` plumbing."""

from __future__ import annotations

import contextlib
import io
import unittest

from mct import cli, env


class CliTest(unittest.TestCase):
    def test_root_and_group_help(self) -> None:
        buf = io.StringIO()
        with contextlib.redirect_stdout(buf):
            rc = cli.main(["--help"])
        self.assertEqual(rc, 0)
        out = buf.getvalue()
        for group in ("decomp", "pack", "corpus", "probe", "check"):
            self.assertIn(group, out)

        for group, subs in cli.COMMANDS.items():
            gbuf = io.StringIO()
            with contextlib.redirect_stdout(gbuf):
                rc = cli.main([group, "--help"])
            self.assertEqual(rc, 0)
            gout = gbuf.getvalue()
            for sub in subs:
                self.assertIn(sub, gout)

    def test_unknown_group_or_subcommand_exits_2(self) -> None:
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            self.assertEqual(cli.main(["nonexistent"]), 2)
            self.assertEqual(cli.main(["decomp", "nonexistent"]), 2)
            self.assertEqual(cli.main(["--data-root"]), 2)

    def test_subcommand_help_loads_each_registered_module(self) -> None:
        for group, subs in cli.COMMANDS.items():
            for sub, (mod_name, _) in subs.items():
                if mod_name == "mct.pack.preview":
                    continue
                buf = io.StringIO()
                with contextlib.redirect_stdout(buf):
                    with self.assertRaises(SystemExit) as ctx:
                        cli.main([group, sub, "--help"])
                self.assertEqual(ctx.exception.code, 0, f"{group} {sub} --help failed")

    def test_data_root_override_is_scoped_to_invocation(self) -> None:
        before = env._active_data_root
        buf = io.StringIO()
        with contextlib.redirect_stdout(buf):
            rc = cli.main(["--data-root", "/tmp/scoped-root", "--help"])
        self.assertEqual(rc, 0)
        self.assertEqual(env._active_data_root, before)


if __name__ == "__main__":
    unittest.main()
