import importlib.util
import sys
import tempfile
import unittest
from pathlib import Path

MODULE_PATH = Path(__file__).resolve().with_name("check-test-hygiene.py")
SPEC = importlib.util.spec_from_file_location("check_test_hygiene", MODULE_PATH)
assert SPEC is not None and SPEC.loader is not None
hygiene = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = hygiene
SPEC.loader.exec_module(hygiene)


def write(root: Path, rel: str, text: str) -> Path:
    path = root / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")
    return path


class CheckTestHygieneTests(unittest.TestCase):
    def test_flags_retired_reference_pack_literal_and_ignores_comments(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src = write(
                root,
                "crates/demo/src/lib.rs",
                """
// Historical note about packs/reference/ is fine in a comment.
/* Also packs/reference in a block comment */
#[cfg(test)]
mod tests {
    #[test]
    fn bad() {
        let _ = "../../packs/reference";
    }
}
""",
            )
            found = hygiene.scan_file(src, src.read_text(encoding="utf-8"), repo=root)
            self.assertEqual(len(found["retired_reference_pack"]), 1)
            self.assertEqual(len(found["unscoped_disk_pack"]), 0)

    def test_unscoped_disk_pack_hard_fails_while_mechabellum_gate_is_ratcheted(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src = write(
                root,
                "crates/demo/tests/pack.rs",
                """
#[test]
fn unscoped_pack_reader() {
    let _ = "../../packs/custom";
}

#[cfg(feature = "mechabellum-tests")]
#[test]
fn legacy_gated() {
    let _ = "../../packs/mechabellum";
}
""",
            )
            found = hygiene.scan_file(src, src.read_text(encoding="utf-8"), repo=root)
            self.assertEqual(len(found["unscoped_disk_pack"]), 1)
            self.assertIn("packs/custom", found["unscoped_disk_pack"][0])
            self.assertEqual(len(found["mechabellum_tests_gates"]), 1)

    def test_too_many_lines_tracks_cfg_test_across_multiline_raw_strings(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src = write(
                root,
                "crates/demo/src/engine.rs",
                r'''
#[allow(clippy::too_many_lines)]
pub fn prod_fn() {}

#[cfg(test)]
mod tests {
    #[test]
    #[allow(clippy::too_many_lines)]
    fn first_big_test() {
        let _json = r#"{
            "unbalanced_quote_in_raw": "}",
            "nested": { "a": 1 }
        }"#;
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn second_big_test() {}
}
''',
            )
            found = hygiene.scan_file(src, src.read_text(encoding="utf-8"), repo=root)
            # Production `prod_fn` is excluded; both tests inside `#[cfg(test)]` are caught.
            self.assertEqual(len(found["test_too_many_lines"]), 2)

    def test_review_regression_names_caught_only_in_tests(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src = write(
                root,
                "crates/demo/src/foo_tests.rs",
                """
#[test]
fn round4_review_regressions_everything() {}

#[test]
fn review_regressions_misc() {}

#[test]
fn movement_fsm_handles_cancel() {}
""",
            )
            found = hygiene.scan_file(src, src.read_text(encoding="utf-8"), repo=root)
            self.assertEqual(len(found["review_regression_tests"]), 2)

    def test_file_level_cfg_mechabellum_tests_covers_whole_file(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src = write(
                root,
                "crates/demo/tests/legacy.rs",
                """
#![cfg(feature = "mechabellum-tests")]

#[test]
fn legacy() {
    let _ = "../../packs/mechabellum";
}
""",
            )
            found = hygiene.scan_file(src, src.read_text(encoding="utf-8"), repo=root)
            self.assertEqual(len(found["unscoped_disk_pack"]), 0)
            self.assertEqual(len(found["mechabellum_tests_gates"]), 1)


if __name__ == "__main__":
    unittest.main()
