"""Test zword.py helpers (signature sanitization, interface slots, C normalization, closure) without the game."""

import importlib.util
from pathlib import Path
import sqlite3
import tempfile
import unittest


SPEC = importlib.util.spec_from_file_location("zword_mod", Path(__file__).with_name("zword.py"))
zword = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(zword)


class ZwordHelpersTests(unittest.TestCase):
    def test_sanitize_signature(self):
        self.assertEqual(
            zword.sanitize_signature(
                "bool GameRiver_Fight_FightCoreSystem__IsStepFinish "
                "(GameRiver_Fight_FightCoreSystem_o* __this, const MethodInfo* method);"
            ),
            "bool GameRiver_Fight_FightCoreSystem__IsStepFinish(GameRiver_Fight_FightCoreSystem_o* __this)",
        )
        self.assertEqual(
            zword.sanitize_signature(
                "void Foo__Bar (Foo_o* __this, uint8_t , System_Byte_array* , const MethodInfo* method);"
            ),
            "void Foo__Bar(Foo_o* __this, uint8_t arg_1, System_Byte_array* arg_2)",
        )
        self.assertEqual(
            zword.sanitize_signature("void Static__Init (const MethodInfo* method);"),
            "void Static__Init(void)",
        )

    def test_interface_slots_and_annotation(self):
        with tempfile.TemporaryDirectory() as tmp:
            dump = Path(tmp) / "dump.cs"
            dump.write_text(
                "// Namespace: GameRiver.Fight\n"
                "public interface IFightGroup\n"
                "{\n"
                "\t// Slot: 4\n"
                "\tpublic abstract IReadOnlyList<FightTeam> GetTeams();\n"
                "}\n"
                "// Namespace: System.Collections.Generic\n"
                "public interface IReadOnlyCollection<out T> : IEnumerable<T>\n"
                "{\n"
                "\t// Slot: 0\n"
                "\tpublic abstract int get_Count();\n"
                "}\n",
                encoding="utf-8",
            )
            slots = zword.parse_interface_slots(dump)
            self.assertEqual(slots[("GameRiver.Fight.IFightGroup", 4)], "GetTeams")
            self.assertEqual(slots[("System.Collections.Generic.IReadOnlyCollection`1", 0)], "get_Count")

            annotator = zword.InterfaceAnnotator(slots)
            sample = "\n".join(
                [
                    "uint64_t v7 = System.Collections.Generic.IReadOnlyCollection<GroupController>_TypeInfo;",
                    "v10 = (struct s_1 *)sub_5d286c(v4, v7, 0) /* arguments inferred */;",
                    "if (*(uint64_t*)v13 == v7) {",
                    "    uint64_t v14 = v8 + ((uint64_t)(int32_t)*(uint32_t*)(v11 + ((uint64_t)(uint16_t)v12 << 4) + 8) << 4);",
                    "}",
                    "uint64_t v24 = GameRiver.Fight.IFightGroup_TypeInfo;",
                    "v27 = (struct s_2 *)sub_5d286c(v23, v24, 4) /* arguments inferred */;",
                    "if (*(uint64_t*)v30 == v24) {",
                    "    uint64_t v31 = v25 + ((uint64_t)(int32_t)(*(uint32_t*)(v28 + ((uint64_t)(uint16_t)v29 << 4) + 8) + 4) << 4);",
                    "}",
                ]
            )
            annotated = annotator.annotate(sample)
            self.assertIn("/* System.Collections.Generic.IReadOnlyCollection<GroupController>.get_Count */", annotated)
            self.assertIn("/* GameRiver.Fight.IFightGroup.GetTeams */", annotated)
            self.assertEqual(annotated.count("IFightGroup.GetTeams"), 2)
            self.assertEqual(annotated.count("IReadOnlyCollection<GroupController>.get_Count"), 2)

    def test_normalize_c(self):
        before = (
            "// assumes: aapcs64 at 1 call\n"
            "struct s_2c08d60_1 *v1 = (struct s_2c08d60_1 *)sub_5d286c(x0, g_503776a, 0x12345);\n"
        )
        after = (
            "// assumes: aapcs64 at 2 calls\n"
            "struct s_2f11a00_1 *v1 = (struct s_2f11a00_1 *)sub_601200(x0, g_5199000, 0x99999);\n"
        )
        self.assertEqual(zword.normalize_c(before), zword.normalize_c(after))

    def test_type_closure_topological_order(self):
        with tempfile.TemporaryDirectory() as tmp:
            dumper = Path(tmp) / "dumper"
            dumper.mkdir()
            (dumper / "dump.cs").write_text("", encoding="utf-8")
            flat_h = (
                "struct InnerVal {\n\tint32_t x;\n};\n"
                "struct FarPtr {\n\tint32_t z;\n};\n"
                "struct MidPtr {\n\tFarPtr* far;\n};\n"
                "struct Root_Fields {\n\tInnerVal v;\n\tMidPtr* mid;\n};\n"
                "struct Root_o {\n\tvoid* klass;\n\tvoid* monitor;\n\tRoot_Fields fields;\n};\n"
            )
            meta = Path(tmp) / "meta.sqlite"
            zword.build_meta_db(dumper, flat_h, meta, {"ScriptMethod": []})
            conn = sqlite3.connect(meta)
            conn.row_factory = sqlite3.Row
            try:
                header, defined = zword.build_type_closure(conn, ["Root_o"], max_ptr_depth=1)
            finally:
                conn.close()
            self.assertIn("InnerVal", defined)
            self.assertIn("Root_Fields", defined)
            self.assertIn("Root_o", defined)
            self.assertIn("MidPtr", defined)
            self.assertNotIn("FarPtr", defined)
            self.assertIn("typedef struct FarPtr FarPtr;", header)
            self.assertLess(defined.index("InnerVal"), defined.index("Root_Fields"))
            self.assertLess(defined.index("Root_Fields"), defined.index("Root_o"))


if __name__ == "__main__":
    unittest.main()
