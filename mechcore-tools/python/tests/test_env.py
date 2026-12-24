"""Unit tests for `mct.env` data-root, work-root, and binary discovery."""

from __future__ import annotations

import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest import mock

from mct import env


class EnvDiscoveryTest(unittest.TestCase):
    def setUp(self) -> None:
        self._prev_active = env._active_data_root
        env.set_data_root(None)

    def tearDown(self) -> None:
        env.set_data_root(self._prev_active)

    def test_tools_root_points_to_mechcore_tools(self) -> None:
        root = env.tools_root()
        self.assertTrue((root / "pyproject.toml").is_file())
        self.assertTrue((root / "python" / "mct" / "env.py").is_file())

    def test_data_root_priority_explicit_then_active_then_env_then_cwd(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp).resolve()
            explicit_dir = base / "explicit"
            active_dir = base / "active"
            env_dir = base / "from_env"
            cwd_root = base / "from_cwd"
            nested = cwd_root / "a" / "b"
            for d in (explicit_dir, active_dir, env_dir, nested):
                d.mkdir(parents=True, exist_ok=True)
            (cwd_root / "GAME_VERSION").write_text("1.0.0\n", encoding="utf-8")

            with mock.patch.dict(os.environ, {"MECHCORE_DATA_ROOT": str(env_dir)}, clear=False):
                # 1. explicit argument wins
                env.set_data_root(active_dir)
                self.assertEqual(env.data_root(explicit_dir), explicit_dir)
                # 2. active --data-root wins over MECHCORE_DATA_ROOT
                self.assertEqual(env.data_root(), active_dir)
                # 3. MECHCORE_DATA_ROOT wins over CWD walk-up
                env.set_data_root(None)
                self.assertEqual(env.data_root(), env_dir)

            # 4. CWD walk-up finds GAME_VERSION ancestor
            with mock.patch.dict(os.environ, {"MECHCORE_DATA_ROOT": ""}, clear=False):
                with mock.patch.object(Path, "cwd", return_value=nested):
                    self.assertEqual(env.data_root(), cwd_root)

    def test_work_root_falls_back_outside_git_and_shares_across_worktrees(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp).resolve()
            plain = base / "plain"
            plain.mkdir()
            (plain / "GAME_VERSION").write_text("1.0.0\n", encoding="utf-8")

            with mock.patch.dict(os.environ, {"MECHCORE_WORK_ROOT": ""}, clear=False):
                self.assertEqual(env.work_root(plain), plain / "work")

            # Real git repo + linked worktree must share one common work/ root.
            repo = base / "repo"
            wt = base / "wt"
            repo.mkdir()
            git_env = dict(
                os.environ,
                GIT_AUTHOR_NAME="test",
                GIT_AUTHOR_EMAIL="test@example.com",
                GIT_COMMITTER_NAME="test",
                GIT_COMMITTER_EMAIL="test@example.com",
            )
            subprocess.run(["git", "init", "-q"], cwd=repo, check=True, env=git_env)
            (repo / "GAME_VERSION").write_text("1.0.0\n", encoding="utf-8")
            subprocess.run(["git", "add", "GAME_VERSION"], cwd=repo, check=True, env=git_env)
            subprocess.run(["git", "commit", "-q", "-m", "init"], cwd=repo, check=True, env=git_env)
            subprocess.run(["git", "worktree", "add", "-q", str(wt), "-b", "wt-branch"], cwd=repo, check=True, env=git_env)

            with mock.patch.dict(os.environ, {"MECHCORE_WORK_ROOT": ""}, clear=False):
                self.assertEqual(env.work_root(repo), repo / "work")
                self.assertEqual(env.work_root(wt), repo / "work")

    def test_binary_and_steam_env_overrides(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp).resolve()
            fake_app = base / "Custom.app"
            fake_mc = base / "mechcore-custom"
            fake_tools = base / "mechcore-tools-custom"
            with mock.patch.dict(
                os.environ,
                {
                    "MECHABELLUM_APP": str(fake_app),
                    "MECHCORE_BIN": str(fake_mc),
                    "MECHCORE_TOOLS_BIN": str(fake_tools),
                },
                clear=False,
            ):
                self.assertEqual(env.steam_app(), fake_app)
                self.assertEqual(env.steam_data_dir(), fake_app / "Contents/Resources/Data")
                self.assertEqual(env.mechcore_bin(), fake_mc)
                self.assertEqual(env.tools_bin(), fake_tools)

            # Fallback to <data_root>/target/release/mechcore when env & PATH miss.
            with mock.patch.dict(os.environ, {"MECHCORE_BIN": ""}, clear=False):
                with mock.patch("shutil.which", return_value=None):
                    self.assertEqual(env.mechcore_bin(data=base), base / "target/release/mechcore")

    def test_extract_data_root_arg(self) -> None:
        root, rest = env.extract_data_root_arg(["--data-root", "/tmp/data", "pack", "rules", "--check"])
        self.assertEqual(root, Path("/tmp/data"))
        self.assertEqual(rest, ["pack", "rules", "--check"])

        root2, rest2 = env.extract_data_root_arg(["pack", "rules", "--data-root=/tmp/d2", "--", "--data-root", "ignored"])
        self.assertEqual(root2, Path("/tmp/d2"))
        self.assertEqual(rest2, ["pack", "rules", "--", "--data-root", "ignored"])

        with self.assertRaises(ValueError):
            env.extract_data_root_arg(["--data-root"])


if __name__ == "__main__":
    unittest.main()
