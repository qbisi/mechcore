#!/usr/bin/env python3
"""Unit tests for scripts/check/check-fixture-readers.py."""

import importlib.util
import tempfile
import unittest
from pathlib import Path

MODULE_PATH = Path(__file__).resolve().parent / "check-fixture-readers.py"
SPEC = importlib.util.spec_from_file_location("check_fixture_readers", MODULE_PATH)
assert SPEC and SPEC.loader
MOD = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MOD)


class FixtureReadersTest(unittest.TestCase):
    def test_distinguishes_root_tests_from_comments_and_crate_fixtures(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            source = repo / "crates/document/src/lib.rs"
            source.parent.mkdir(parents=True)
            source.write_text("", encoding="utf-8")

            crate_fixture = repo / "crates/document/tests/fixtures/invalid.yaml"
            crate_fixture.parent.mkdir(parents=True)
            crate_fixture.write_text("kind: layout\n", encoding="utf-8")

            root_fixture = repo / "tests/units/sample/fight.yaml"
            root_fixture.parent.mkdir(parents=True)
            root_fixture.write_text("kind: fight\n", encoding="utf-8")

            passes = [
                '/// `tests/units/sample/fight.yaml` pins it.',
                'let x = 1; // read tests/units/sample/fight.yaml by hand',
                'include_str!("../tests/fixtures/invalid.yaml")',
            ]
            caught = [
                'include_bytes!("../../../tests/units/sample/fight.yaml")',
                'PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/units/sample/fight.yaml")',
                'repository().join("tests/units/sample/fight.yaml")',
                'root.join("tests")',
            ]

            for line in passes:
                self.assertEqual(MOD.findings(source, line, repo=repo), [], line)
            for line in caught:
                self.assertTrue(MOD.findings(source, line, repo=repo), line)


if __name__ == "__main__":
    unittest.main()
