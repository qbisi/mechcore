"""Test mechcore-tools/scripts/decomp/query.py against synthetic local decompilation trees."""

import contextlib
import importlib.util
import io
import json
from pathlib import Path
import sqlite3
import tempfile
import unittest
from unittest.mock import patch


SPEC = importlib.util.spec_from_file_location("decomp_query", Path(__file__).with_name("query.py"))
decomp_query = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(decomp_query)


def build_synthetic_decomp(root: Path) -> None:
    for version in ("1.0.0.1", "2.0.0.2"):
        base = root / version
        cs = base / "cpp2il/DiffableCs/GRFight/GameRiver/Fight/DemoSys.cs"
        cs.parent.mkdir(parents=True, exist_ok=True)
        cs.write_text(
            "namespace GameRiver.Fight;\npublic class DemoSys {\n"
            "\t[Calls(Type = typeof(OtherSys), Member = \"Step\", ReturnType = typeof(void))]\n"
            "\tpublic void Tick() { }\n}\n",
            encoding="utf-8",
        )

        db = sqlite3.connect(base / "index.sqlite")
        db.executescript(
            """
            CREATE TABLE sources (id integer primary key, path text not null unique, kind text not null, sha256 text not null, size integer not null);
            CREATE TABLE symbols (id text primary key, assembly text not null, namespace text not null, type_name text not null, name text not null, kind text not null, signature text not null, source_id integer not null, start_line integer not null, end_line integer not null);
            CREATE TABLE calls (caller_id text not null, target_label text not null, target_id text, resolution text not null);
            """
        )
        db.execute("INSERT INTO sources VALUES (1, 'DiffableCs/GRFight/GameRiver/Fight/DemoSys.cs', 'csharp', 'a', 1)")
        db.execute("INSERT INTO symbols VALUES ('cs-type', 'GRFight', 'GameRiver.Fight', 'DemoSys', 'DemoSys', 'type', 'DemoSys', 1, 2, 2)")
        db.execute("INSERT INTO symbols VALUES ('cs-tick', 'GRFight', 'GameRiver.Fight', 'DemoSys', 'Tick', 'method', 'public void Tick()', 1, 4, 4)")
        db.execute("INSERT INTO calls VALUES ('cs-tick', '0x123456', NULL, 'external')")
        db.execute("INSERT INTO calls VALUES ('cs-tick', 'OtherSys.Step', NULL, 'external')")
        db.commit()
        db.close()

    v2 = root / "2.0.0.2"
    (v2 / "resources").mkdir(parents=True, exist_ok=True)
    (v2 / "level0").mkdir(parents=True, exist_ok=True)
    (v2 / "sharedassets0").mkdir(parents=True, exist_ok=True)
    (v2 / "resources/LanguageSourceAsset.json").write_text(
        json.dumps(
            {
                "m_Structure": {
                    "mSource": {
                        "mLanguages": [{"Name": "English"}, {"Name": "简体中文"}],
                        "mTerms": [
                            {"Term": "ConfigData/BuffData/name_77", "Languages": ["Test Buff", "测试"]},
                            {"Term": "ConfigData/BuffData/description_77", "Languages": ["Adds {0}% speed", "增加{0}%"]},
                        ],
                    }
                }
            }
        ),
        encoding="utf-8",
    )
    (v2 / "config-data-container.json").write_text(
        json.dumps({"m_Structure": {"buffDatas": [{"id": 77, "name": "测试", "descParams": "25"}]}}),
        encoding="utf-8",
    )
    (v2 / "level0/DemoGroupData.json").write_text(
        json.dumps({"m_Structure": {"items": [{"id": 9, "tag": "alpha"}]}}),
        encoding="utf-8",
    )


class QueryTests(unittest.TestCase):
    def setUp(self):
        room = tempfile.TemporaryDirectory()
        self.addCleanup(room.cleanup)
        self.decomp = Path(room.name)
        build_synthetic_decomp(self.decomp)
        decomp_query.build_data._load.cache_clear()
        decomp_query.build_data._terms.cache_clear()
        decomp_query.build_data._english_by_row.cache_clear()
        for target, val in (
            (decomp_query, "DECOMP"),
            (decomp_query.build_data, "DECOMP"),
        ):
            p = patch.object(target, val, self.decomp)
            p.start()
            self.addCleanup(p.stop)

    def run_cli(self, *argv: str) -> tuple[int, str]:
        buf = io.StringIO()
        with contextlib.redirect_stdout(buf):
            rc = decomp_query.main(list(argv))
        return rc, buf.getvalue()

    def test_symbols_and_calls(self):
        rc, out = self.run_cli("--build", "2.0.0.2", "--json", "symbols", "DemoSys.Tick")
        self.assertEqual(rc, 0)
        rows = json.loads(out)
        self.assertEqual([r["name"] for r in rows], ["Tick"])

        rc, out = self.run_cli("--build", "2.0.0.2", "--json", "calls", "DemoSys.Tick", "--direction", "callees")
        self.assertEqual(rc, 0)
        payload = json.loads(out)
        self.assertEqual([t["target_label"] for t in payload["callees"][0]["targets"]], ["OtherSys.Step"])

        rc, out = self.run_cli("--build", "2.0.0.2", "--json", "calls", "OtherSys.Step", "--direction", "callers")
        self.assertEqual(rc, 0)
        payload = json.loads(out)
        self.assertEqual(payload["callers"][0]["caller"], "GameRiver.Fight.DemoSys.Tick")

    def test_c_decompile_diff_and_cs(self):
        fake_c = [
            {
                "name": "GameRiver.Fight.DemoSys$$Tick",
                "address": "0x2000",
                "signature": "void DemoSys__Tick(DemoSys_o* __this);",
                "cache_path": self.decomp / "2.0.0.2/zword/c/DemoSys.c",
                "cached": False,
                "text": "void DemoSys__Tick(DemoSys_o *__this) { return; }\n",
            }
        ]
        with patch.object(decomp_query.zword_tool, "decompile_build_methods", return_value=(fake_c, [])):
            rc, out = self.run_cli("--build", "2.0.0.2", "c", "DemoSys.Tick")
        self.assertEqual(rc, 0)
        self.assertIn("DemoSys__Tick", out)

        fake_diff = [
            {
                "name": "GameRiver.Fight.DemoSys$$Tick",
                "old_address": "0x1000",
                "new_address": "0x2000",
                "diff": ["--- 1.0.0.1", "+++ 2.0.0.2", "-    return 1;", "+    return 2;"],
            }
        ]
        with patch.object(decomp_query.zword_tool, "diff_build_methods", return_value=fake_diff):
            rc, out = self.run_cli("--build", "2.0.0.2", "c", "DemoSys.Tick", "--since", "1.0.0.1")
        self.assertEqual(rc, 0)
        self.assertIn("-    return 1;", out)
        self.assertIn("+    return 2;", out)

        rc, out = self.run_cli("--build", "2.0.0.2", "cs", "DemoSys")
        self.assertEqual(rc, 0)
        self.assertIn("public class DemoSys", out)

    def test_data_queries(self):
        rc, out = self.run_cli("--build", "2.0.0.2", "--json", "data", "buffDatas", "--id", "77", "--describe")
        self.assertEqual(rc, 0)
        payload = json.loads(out)
        self.assertEqual(payload["rows"][0]["name"], "Test Buff")
        self.assertEqual(payload["rows"][0]["_description"], "Adds 25% speed")

        rc, out = self.run_cli("--build", "2.0.0.2", "--json", "data", "DemoGroupData", "--match", "alpha")
        self.assertEqual(rc, 0)
        payload = json.loads(out)
        self.assertEqual(payload["rows"][0]["_group"], "items")
        self.assertEqual(payload["rows"][0]["id"], 9)


if __name__ == "__main__":
    unittest.main()
