"""Unit tests for `mct.decomp.dump_cs` and deduplicated `adapter_check`."""

from __future__ import annotations

from pathlib import Path
import tempfile
import unittest

from mct.decomp import adapter_check, dump_cs

SAMPLE_DUMP = """\
// Image 0: GRCore.dll - 0
// Image 1: GRFight.dll - 10

// Namespace: GameRiver.Fight
[Serializable]
public class FightMech : FightActor // TypeDefIndex: 11
{
\t// Fields
\tpublic int unitId; // 0x10
\tprivate SyncDictionary<int, float> siegeModeOwnerDurations; // 0x20
\tprivate Dictionary<int, int> plainMap; // 0x28

\t// Properties
\tpublic int UnitId { get; }

\t// Methods

\t// RVA: 0x1000 Offset: 0x1000 VA: 0x1000
\tpublic void .ctor() { }

\t// RVA: 0x1040 Offset: 0x1040 VA: 0x1040 Slot: 4
\tpublic virtual int GetLife(bool includeShield) { }

\t// RVA: -1 Offset: -1
\tpublic T GetComponent<T>() { }
\t/* GenericInstMethod :
\t|
\t|-RVA: 0x2000 Offset: 0x2000 VA: 0x2000
\t|-FightMech.GetComponent<object>
\t*/
}

""" + "// Namespace: \n" + """\
public struct FightMech.InnerState // TypeDefIndex: 12
{
\t// Fields
\tpublic float elapsed; // 0x0
}
"""


class DumpCsTest(unittest.TestCase):
    def test_parse_dump_fields_methods_and_nested_namespace(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            dump_path = Path(tmp) / "dump.cs"
            dump_path.write_text(SAMPLE_DUMP, encoding="utf-8")

            lines, assemblies, types = dump_cs.parse_dump(
                dump_path, parse_methods=True, parse_fields=True
            )
            self.assertEqual(assemblies, ["GRCore", "GRFight"])
            self.assertEqual(len(types), 2)

            mech, inner = types
            self.assertEqual(mech.assembly, "GRFight")
            self.assertEqual(mech.namespace, "GameRiver.Fight")
            self.assertEqual([f.name for f in mech.fields], ["unitId", "siegeModeOwnerDurations", "plainMap"])
            self.assertEqual(mech.fields[1].offset, 0x20)
            self.assertIn("SyncDictionary", mech.fields[1].type_name)
            self.assertEqual([m.name for m in mech.methods], [".ctor", "GetLife", "GetComponent"])
            self.assertEqual(mech.methods[1].slot, 4)
            self.assertEqual(mech.methods[2].generic_rvas, [0x2000])

            # Nested struct inherits enclosing outer namespace
            self.assertEqual(inner.type_name, "FightMech+InnerState")
            self.assertEqual(inner.namespace, "GameRiver.Fight")
            self.assertEqual(inner.fields[0].name, "elapsed")

            # extract_declarations drops attributes, RVAs, TypeDefIndex, GenericInstMethod
            decls = dump_cs.extract_declarations(lines, mech)
            self.assertEqual(decls[0], "public class FightMech : FightActor")
            self.assertTrue(any("unitId; // 0x10" in d for d in decls))
            self.assertFalse(any("TypeDefIndex" in d or "[Serializable]" in d or "RVA:" in d for d in decls))

    def test_adapter_check_reuses_dump_cs_and_catches_drift(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            dump_path = base / "dump.cs"
            dump_path.write_text(SAMPLE_DUMP, encoding="utf-8")
            src_dir = base / "src"
            src_dir.mkdir()
            (src_dir / "sample.rs").write_text(
                """\
fn ok(api: &Api) {
    let cls = api.class("GRFight.dll", "GameRiver.Fight", "FightMech");
    let nested = api.class("GRFight.dll", "GameRiver.Fight", "FightMech+InnerState");
    let _f = api.field(cls, "unitId");
    let _m = api.method(cls, "GetLife");
    let sync = api.field(cls, "siegeModeOwnerDurations");
    let _entries = api.sync_dictionary_entries(sync);
}
fn bad(api: &Api) {
    let _missing_cls = api.class("GRFight.dll", "GameRiver.Fight", "GhostClass");
    let _missing_fld = api.field(cls, "missingField");
    let _missing_mth = api.method(cls, "MissingMethod");
    let wrong = field(api, obj, "siegeModeOwnerDurations");
    let _entries = api.dictionary_entries(wrong);
}
#[cfg(test)]
mod tests {
    fn ignored(api: &Api) {
        let _ = api.class("GRFight.dll", "GameRiver.Fight", "OnlyInTests");
    }
}
""",
                encoding="utf-8",
            )

            classes, fields, methods = dump_cs.adapter_symbols(dump_path)
            report = adapter_check.scan_adapter(src_dir, classes, fields, methods, rel_base=base)
            kinds = {err["kind"] for err in report["errors"]}
            self.assertEqual(
                kinds,
                {"missing_class", "missing_field", "missing_method", "container_mismatch"},
            )
            self.assertEqual(len(report["errors"]), 4)


if __name__ == "__main__":
    unittest.main()
