"""Unit tests for scripts/record-fights.py without requiring the game."""

import importlib.util
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch


SPEC = importlib.util.spec_from_file_location("record_fights", Path(__file__).with_name("record-fights.py"))
rf = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(rf)

SAMPLE_FIGHT = """# Sample fixture comment
schema: mechcore.fight
source: simulator
ticks: 10
outcome: {winner: blue, remaining: []}
asserts:
  - sql: SELECT 1
    rows: [[1]]
ticks: 10
hashes: [abc]
"""


class RecordFightsTests(unittest.TestCase):
    def test_split_and_failures_resolution(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            failures = root / "failures.jsonl"
            failures.write_text(
                json.dumps({"valid": False, "path": "tests/a.yaml"}) + "\n"
                + json.dumps({"valid": True, "path": "tests/ok.yaml"}) + "\n"
                + json.dumps({"valid": False, "path": "tests/a.yaml"}) + "\n",
                encoding="utf-8",
            )
            with patch.object(rf, "ROOT", root):
                args = rf.parse_arguments(["--from-failures", str(failures), "--update"])
                fights = rf.resolve_fights(args)
            self.assertEqual(fights, [root / "tests/a.yaml"])

        text = "# header\nschema: mechcore.fight\nsource: game\noutcome:\n  winner: blue\nasserts:\n  - sql: SELECT 1\nticks:\n  blue: []\n"
        leading, before, outcome, asserts, tail = rf.split_sections(text)
        self.assertEqual(leading, "# header\n")
        self.assertTrue(rf.is_expanded_outcome(outcome))
        self.assertIn("asserts:", asserts)
        self.assertIn("ticks:", tail)

    def test_update_triage_sim_diff_assert_failed_and_strip(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            f_ok = root / "tests/topic/ok.yaml"
            f_diff = root / "tests/topic/diff.yaml"
            f_ok.parent.mkdir(parents=True)
            fixture_body = "# note\nschema: mechcore.fight\nsource: game\noutcome: {winner: blue}\nasserts:\n  - sql: SELECT 1\n    rows: [[1]]\nticks:\n  seed: 1\n"
            f_ok.write_text(fixture_body, encoding="utf-8")
            f_diff.write_text(fixture_body, encoding="utf-8")
            state_file = root / "state.json"

            def fake_run(cmd):
                if "convert" in cmd and "--to" in cmd and "mcfr" in cmd:
                    out = Path(cmd[cmd.index("mcfr") + 3])
                    out.parent.mkdir(parents=True, exist_ok=True)
                    out.write_bytes(b"mcfr")
                    return subprocess.CompletedProcess(cmd, 0, "", "")
                if "diff" in cmd:
                    rc = 1 if "diff.yaml" in cmd[2] or "tests__topic__diff" in cmd[2] else 0
                    return subprocess.CompletedProcess(cmd, rc, "tick 5 differs\n" if rc else "", "")
                if "convert" in cmd and "fight" in cmd:
                    return subprocess.CompletedProcess(cmd, 0, "schema: mechcore.fight\noutcome: {winner: red}\nticks:\n  seed: 2\n", "")
                if "verify" in cmd:
                    txt = Path(cmd[-1]).read_text(encoding="utf-8")
                    rc = 1 if "asserts:" in txt else 0
                    return subprocess.CompletedProcess(cmd, rc, "assert mismatch" if rc else "ok", "")
                raise AssertionError(cmd)

            with patch.object(rf, "ROOT", root), patch.object(rf, "run", side_effect=fake_run):
                rc = rf.main(["--update", "--out", str(root / "mcfr"), "--state", str(state_file), str(f_ok), str(f_diff)])
                self.assertEqual(rc, 1)
                state = json.loads(state_file.read_text(encoding="utf-8"))
                self.assertEqual(state["tests/topic/ok.yaml"]["status"], "ASSERT_FAILED")
                self.assertEqual(state["tests/topic/diff.yaml"]["status"], "SIM_DIFF")
                self.assertTrue((root / "mcfr/tests__topic__diff.game.mcfr").exists())
                self.assertTrue((root / "mcfr/tests__topic__diff.sim.mcfr").exists())

                rc2 = rf.main(["--update", "--strip-asserts", "--out", str(root / "mcfr"), "--state", str(state_file), str(f_ok)])
                self.assertEqual(rc2, 0)
                updated = f_ok.read_text(encoding="utf-8")
                self.assertIn("outcome: {winner: red}", updated)
                self.assertNotIn("asserts:", updated)
                self.assertFalse((root / "mcfr/tests__topic__ok.game.mcfr").exists())


if __name__ == "__main__":
    unittest.main()
