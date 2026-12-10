"""Unit tests for scripts/corpus/verify-matches.py without requiring a corpus checkout."""

import importlib.util
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch


SPEC = importlib.util.spec_from_file_location(
    "verify_matches",
    Path(__file__).with_name("verify-matches.py"),
)
verify_matches = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(verify_matches)


class VerifyMatchesTests(unittest.TestCase):
    def test_discover_and_filter_by_build(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            t1 = root / "work/replay/tournaments/2026-10-24-asia/a.yaml"
            m1 = root / "work/replay/matches/2.0.0.1/b.yaml"
            t1.parent.mkdir(parents=True)
            m1.parent.mkdir(parents=True)
            t1.write_text("kind: match\nbuild: 2.0.0.1\n---\nkind: state\nround: 0\n---\nkind: result\n", encoding="utf-8")
            m1.write_text("kind: match\nbuild: 2.1.0.1\n---\nkind: state\nround: 0\n", encoding="utf-8")

            all_files, builds = verify_matches.discover_matches(root, None, "all", None)
            self.assertEqual([p.name for p in all_files], ["a.yaml", "b.yaml"])
            self.assertEqual(builds[t1.resolve()], "2.0.0.1")
            self.assertEqual(builds[m1.resolve()], "2.1.0.1")

            only_old, _ = verify_matches.discover_matches(root, None, "2.0.0.1", None)
            self.assertEqual([p.name for p in only_old], ["a.yaml"])

            only_sub, _ = verify_matches.discover_matches(root, None, "all", "2026-10-24-asia")
            self.assertEqual([p.name for p in only_sub], ["a.yaml"])

    def test_summarize_tracks_builds_and_stdin_order(self):
        p1 = Path("a.yaml")
        p2 = Path("b.yaml")
        reports = [
            {
                "valid": True,
                "coverage": {"total": {"equal": 2, "unequal": 0, "unimplemented": 0, "fight": 1}},
                "fights": {"rounds": [{"round": 1, "result": "equal"}]},
            },
            {
                "valid": False,
                "error": "round 1 differs",
                "coverage": {"total": {"equal": 1, "unequal": 1, "unimplemented": 0, "fight": 0}},
                "fights": {"rounds": []},
            },
        ]
        with patch.object(verify_matches, "pinned", return_value=False):
            summary = verify_matches.summarize([p1, p2], {p1: "2.0.0.1", p2: "2.1.0.1"}, reports, [None, None])
        self.assertEqual(summary["matches"], 2)
        self.assertEqual(summary["valid"], 1)
        self.assertEqual(summary["builds"], {"2.0.0.1": {"matches": 1, "valid": 1}, "2.1.0.1": {"matches": 1, "valid": 0}})


if __name__ == "__main__":
    unittest.main()
