#!/usr/bin/env python3
"""Unit tests for scripts/check/check-core-clean.py."""

from __future__ import annotations

import importlib.util
import json
import sys
import tempfile
import unittest
from pathlib import Path

MODULE_PATH = Path(__file__).resolve().parent / "check-core-clean.py"
SPEC = importlib.util.spec_from_file_location("check_core_clean", MODULE_PATH)
assert SPEC is not None and SPEC.loader is not None
check_core_clean = importlib.util.module_from_spec(SPEC)
sys.modules["check_core_clean"] = check_core_clean
SPEC.loader.exec_module(check_core_clean)


def write(root: Path, rel: str, content: str) -> None:
    target = root / rel
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(content, encoding="utf-8")


class CheckCoreCleanTests(unittest.TestCase):
    def make_clean_repo(self, root: Path) -> None:
        write(
            root,
            "crates/document/src/lib.rs",
            """
            pub fn load_pack(path: &str) -> &str {
                path
            }

            #[cfg(test)]
            mod tests {
                #[test]
                fn uses_reference_pack() {
                    let _ = "packs/reference/pack.json";
                    // Test comments mentioning Unity or docs/rules/ stay outside non-test ratchet
                    let _ = "marksman";
                }
            }
            """,
        )
        write(
            root,
            "crates/document/tests/compat.rs",
            """
            #![cfg(feature = "mechabellum-tests")]
            const PACK: &str = "packs/mechabellum/pack.json";
            """,
        )
        write(
            root,
            "apps/mechbench/crates/core/src/lib.rs",
            'pub const PACK_DIR: &str = "packs/reference";\n',
        )
        write(root, "package.nix", "{ src = ./packs/reference; }\n")
        write(root, "apps/mechbench/package.nix", "{ src = ../../packs/reference; }\n")
        write(
            root,
            "docs/spec/document/pack.md",
            "# ModPack\n\nRuntime pack specification.\n",
        )

    def test_clean_repo_passes_strict(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.make_clean_repo(root)
            findings = check_core_clean.scan_repo(root)
            code, errors = check_core_clean.evaluate(findings, strict=True)
            self.assertEqual(code, 0, msg=f"unexpected errors: {errors}, findings={findings}")
            self.assertEqual(errors, [])

    def test_hard_fail_catches_embedded_include_and_game_version_and_catalog_calls(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.make_clean_repo(root)
            write(
                root,
                "crates/document/src/bad.rs",
                """
                const DATA: &str = include_str!("../../../packs/mechabellum/data/units.json");
                const MULTI: &str = include_str!(
                    "../../../packs/mechabellum/data/technologies.json"
                );
                const VER: &str = include_str!("../../../GAME_VERSION");
                fn bad() {
                    let _ = CompiledCatalog::embedded();
                    let _ = Economy::current();
                }
                """,
            )
            write(root, "package.nix", "{ ver = ./GAME_VERSION; }\n")
            findings = check_core_clean.scan_repo(root)
            counts = check_core_clean.counts_of(findings)
            self.assertEqual(counts["embedded_include"], 3)
            self.assertEqual(counts["game_version_ref"], 2)
            self.assertEqual(counts["catalog_embedded_call"], 2)
            self.assertEqual(counts["commercial_pack_literal"], 2)

            code, errors = check_core_clean.evaluate(findings)
            self.assertEqual(code, 1)
            self.assertEqual(len(errors), 4)

            # --report always exits 0
            report_code, _ = check_core_clean.evaluate(findings, report=True)
            self.assertEqual(report_code, 0)

    def test_opt_in_mechabellum_test_gate_allowed_while_ungated_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.make_clean_repo(root)
            write(
                root,
                "crates/engine/src/opt_in.rs",
                """
                #[cfg(feature = "mechabellum-tests")]
                fn gated_helper() {
                    let _ = "packs/mechabellum/data/meta.json";
                }

                #[ignore = "requires packs/mechabellum"]
                fn ignored_test() {
                    let _ = "packs/mechabellum/pack.json";
                }
                """,
            )
            findings = check_core_clean.scan_repo(root)
            self.assertEqual(check_core_clean.counts_of(findings)["commercial_pack_literal"], 0)

            write(
                root,
                "crates/engine/src/ungated.rs",
                'pub fn leak() -> &\'static str { "packs/mechabellum/pack.json" }\n',
            )
            findings = check_core_clean.scan_repo(root)
            self.assertEqual(check_core_clean.counts_of(findings)["commercial_pack_literal"], 1)

    def test_ratchet_baseline_and_strict_mode(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.make_clean_repo(root)
            write(
                root,
                "crates/simulation/src/unit.rs",
                """
                // See docs/rules/rvo.md and Unity FPCSMath
                pub fn check(name: &str) -> bool {
                    name == "marksman"
                }
                """,
            )
            write(
                root,
                "docs/spec/document/layout.md",
                "Uses Unity and BinaryFormatter and [map](../../rules/map.md).\n",
            )
            findings = check_core_clean.scan_repo(root)
            counts = check_core_clean.counts_of(findings)
            self.assertEqual(counts["hardcoded_commercial_ids"], 1)
            self.assertEqual(counts["docs_rules_refs"], 2)
            self.assertEqual(counts["reverse_engineering_refs"], 2)

            # Default mode passes when hard-fail is 0
            default_code, _ = check_core_clean.evaluate(findings)
            self.assertEqual(default_code, 0)

            # Baseline matching current counts passes
            base_code, _ = check_core_clean.evaluate(findings, baseline=counts)
            self.assertEqual(base_code, 0)

            # Regressing above baseline fails
            tighter = dict(counts, docs_rules_refs=1)
            reg_code, reg_errors = check_core_clean.evaluate(findings, baseline=tighter)
            self.assertEqual(reg_code, 1)
            self.assertTrue(any("docs_rules_refs" in e for e in reg_errors))

            # Strict mode fails
            strict_code, strict_errors = check_core_clean.evaluate(findings, strict=True)
            self.assertEqual(strict_code, 1)
            self.assertEqual(len(strict_errors), 3)

    def test_cfg_all_test_and_brace_resuming_after_inline_tests(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.make_clean_repo(root)
            write(
                root,
                "crates/simulation/src/inline_tests.rs",
                """
                /// Loads `packs/mechabellum` for opt-in regression tests.
                #[cfg(feature = "mechabellum-tests")]
                #[must_use]
                pub fn test_mechabellum() -> &'static str {
                    "packs/mechabellum/pack.json"
                }

                pub struct Sample {
                    pub a: i32,
                    #[cfg(all(test, feature = "mechabellum-tests"))]
                    pub weight_factor: i32,
                    pub b: &'static str,
                }

                pub fn make_sample() -> Sample {
                    Sample {
                        a: 1,
                        #[cfg(all(test, feature = "mechabellum-tests"))]
                        weight_factor: 2,
                        b: "vulcan",
                    }
                }

                #[cfg(all(test, feature = "mechabellum-tests"))]
                fn helper_with_multiline_braces(
                    _x: i32,
                    _y: i32,
                ) -> &'static str {
                    // References docs/rules/ and Unity only in test helper
                    let _ = "line1 {\\n still string }}";
                    let _ = r#"raw { string } }"#;
                    "marksman"
                }

                // Production code AFTER inline test helper must still be scanned!
                pub fn production_leak() -> &'static str {
                    "marksman"
                }
                """,
            )
            findings = check_core_clean.scan_repo(root)
            counts = check_core_clean.counts_of(findings)
            self.assertEqual(counts["commercial_pack_literal"], 0)
            self.assertEqual(counts["docs_rules_refs"], 0)
            self.assertEqual(counts["reverse_engineering_refs"], 0)
            self.assertEqual(counts["hardcoded_commercial_ids"], 2)
            joined = "\n".join(findings["hardcoded_commercial_ids"])
            self.assertIn('"vulcan"', joined)
            self.assertIn('"marksman"', joined)

    def test_bare_docs_rules_trailing_slash_caught(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.make_clean_repo(root)
            write(
                root,
                "crates/document/src/transition.rs",
                """
                /// See `docs/rules/` for details.
                pub fn afford() {}
                """,
            )
            write(
                root,
                "docs/spec/document/state.md",
                "Also check `docs/rules` and `../rules/`.\n",
            )
            findings = check_core_clean.scan_repo(root)
            self.assertEqual(check_core_clean.counts_of(findings)["docs_rules_refs"], 2)

    def test_convert_wire_format_and_grbr_identifier_boundaries(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.make_clean_repo(root)
            # Wire-format parser modules allow wire-format tokens in reverse_engineering_refs
            # while still enforcing 0 hardcoded_commercial_ids and 0 docs_rules_refs.
            write(
                root,
                "crates/document/src/grbr.rs",
                """
                //! BinaryFormatter reader for GRBR / GameRiver.Replay streams.
                pub fn decode_grbr(_bytes: &[u8]) -> &'static str {
                    "GRCore"
                }
                """,
            )
            # Narrow Grbr enum variant and mod grbr are allowed in core code...
            write(
                root,
                "crates/document/src/kind.rs",
                """
                pub enum DocumentKind {
                    Layout,
                    Grbr,
                }
                impl DocumentKind {
                    pub fn name(self) -> &'static str {
                        match self {
                            Self::Layout => "layout",
                            Self::Grbr => "grbr",
                        }
                    }
                }
                """,
            )
            write(
                root,
                "crates/document/src/lib.rs",
                """
                #[cfg(feature = "convert")]
                mod grbr;
                pub fn ok() {}
                """,
            )
            findings = check_core_clean.scan_repo(root)
            code, errors = check_core_clean.evaluate(findings, strict=True)
            self.assertEqual(code, 0, msg=f"unexpected errors={errors}, findings={findings}")

            # ...but comments mentioning GRBR outside convert modules, or commercial IDs /
            # docs/rules/ inside convert modules, MUST still fail!
            write(
                root,
                "crates/document/src/grbr.rs",
                """
                // See docs/rules/replay.md
                pub fn bad_wire() -> &'static str {
                    "marksman"
                }
                """,
            )
            write(
                root,
                "crates/document/src/kind.rs",
                """
                pub fn leak(k: DocumentKind) -> bool {
                    matches!(k, DocumentKind::Grbr) // GRBR comment leak
                }
                """,
            )
            findings2 = check_core_clean.scan_repo(root)
            counts2 = check_core_clean.counts_of(findings2)
            self.assertEqual(counts2["hardcoded_commercial_ids"], 1)
            self.assertEqual(counts2["docs_rules_refs"], 1)
            self.assertEqual(counts2["reverse_engineering_refs"], 1)

    def test_cli_json_and_baseline_file(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.make_clean_repo(root)
            baseline_file = root / "baseline.json"
            rc = check_core_clean.main(
                ["--root", str(root), "--write-baseline", str(baseline_file)]
            )
            self.assertEqual(rc, 0)
            data = json.loads(baseline_file.read_text(encoding="utf-8"))
            self.assertTrue(all(v == 0 for v in data.values()))
            rc2 = check_core_clean.main(
                ["--root", str(root), "--baseline", str(baseline_file), "--strict"]
            )
            self.assertEqual(rc2, 0)


if __name__ == "__main__":
    unittest.main()
