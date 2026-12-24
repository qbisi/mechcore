"""Unit tests for player-name anonymization in `mct.corpus` tools."""

from __future__ import annotations

import contextlib
import io
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest import mock

from mct.corpus import collect_replays, export_replay_corpus, replay, tournament_replays


class CorpusAnonymizationTest(unittest.TestCase):
    def test_header_side_names_and_anonymize_flow_header(self) -> None:
        flow_doc = """\
kind: match
build: 1.0.0
source: game
blue: {name: "Alice, \\"The\\" } Boss: 1", elo_score: 1900, tech_loadout: full}
red: {elo_score: 1850, name: 'Bob''s {Team}, #1', tech_loadout: full}
---
kind: state
round: 0
blue:
  units:
  - {name: crawler, index: 0}
"""
        self.assertEqual(
            replay.header_side_names(flow_doc),
            {"blue": 'Alice, "The" } Boss: 1', "red": "Bob's {Team}, #1"},
        )

        anonymized = replay.anonymize_match_header(flow_doc)
        self.assertEqual(
            replay.header_side_names(anonymized),
            {"blue": "blue", "red": "red"},
        )
        self.assertIn("blue: {name: blue, elo_score: 1900, tech_loadout: full}\n", anonymized)
        self.assertIn("red: {elo_score: 1850, name: red, tech_loadout: full}\n", anonymized)
        # Body segments after `---` must remain untouched.
        self.assertEqual(flow_doc.split("---\n", 1)[1], anonymized.split("---\n", 1)[1])

    def test_header_side_names_and_anonymize_block_header(self) -> None:
        block_doc = """\
kind: match
build: 1.0.0
source: game
blue:
  name: "[BORK] Rendash!"
  elo_score: 2014
  tech_loadout:
    crawler: [replicate]
red:
  name: 玩家A
  tech_loadout:
    fang: [ignite]
---
kind: state
round: 0
"""
        self.assertEqual(
            replay.header_side_names(block_doc),
            {"blue": "[BORK] Rendash!", "red": "玩家A"},
        )

        anonymized = replay.anonymize_match_header(block_doc)
        self.assertEqual(
            replay.header_side_names(anonymized),
            {"blue": "blue", "red": "red"},
        )
        self.assertIn("blue:\n  name: blue\n  elo_score: 2014\n", anonymized)
        self.assertIn("red:\n  name: red\n  tech_loadout:\n", anonymized)
        self.assertEqual(block_doc.split("---\n", 1)[1], anonymized.split("---\n", 1)[1])

    def test_anonymize_match_header_requires_both_sides(self) -> None:
        with self.assertRaises(RuntimeError):
            replay.anonymize_match_header("kind: match\nblue: {name: Alice}\n---\n")

    def test_require_anonymized_names_accepts_default_and_rejects_usernames(self) -> None:
        doc = Path("sample.yaml")
        ok_segments = [{"kind": "match", "blue": {"name": "blue"}, "red": {"name": "red"}}]
        replay.require_anonymized_names(doc, ok_segments, "")

        bad_segments = [{"kind": "match", "blue": {"name": "RealPlayer"}, "red": {"name": "red"}}]
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            with self.assertRaises(SystemExit) as ctx:
                replay.require_anonymized_names(doc, bad_segments, "")
        self.assertEqual(ctx.exception.code, 1)
        self.assertIn("non-anonymized blue.name", err.getvalue())

        # Historical-build fallback reads header text when segments lack side dicts.
        hist_text = "kind: match\nbuild: 0.9.0\nblue: {name: blue}\nred: {name: UserX}\n---\n"
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            with self.assertRaises(SystemExit) as ctx:
                replay.require_anonymized_names(doc, [{"kind": "match", "build": "0.9.0"}], hist_text)
        self.assertEqual(ctx.exception.code, 1)
        self.assertIn("non-anonymized red.name", err.getvalue())

    def test_collect_replays_anonymizes_exported_match_in_corpus_layer(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            native = root / "20261220--1-r2.grbr"
            native.write_bytes(b"fake-grbr")
            captured = {"operation": {"ready": True, "output": str(native)}}
            seen_cmds: list[list[str]] = []

            def fake_run(cmd: list[str], **_kwargs: object) -> subprocess.CompletedProcess[str]:
                seen_cmds.append(cmd)
                Path(cmd[cmd.index("--to") + 2]).write_text(
                    'kind: match\nblue: {name: "Alice, 1", tech_loadout: full}\nred: {name: Bob, tech_loadout: full}\n---\nkind: state\nround: 2\n',
                    encoding="utf-8",
                )
                return subprocess.CompletedProcess(cmd, 0, stdout="{}", stderr="")

            with mock.patch("mct.corpus.collect_replays.subprocess.run", side_effect=fake_run):
                with mock.patch("mct.corpus.rpc.pack_args", return_value=["--pack", "/tmp/pack"]):
                    ok = collect_replays.export_match(Path("/tmp/mechcore"), captured, root)

            self.assertTrue(ok)
            self.assertEqual(len(seen_cmds), 1)
            self.assertNotIn("--anonymize", seen_cmds[0])
            written = (root / "20261220--1-r2.yaml").read_text(encoding="utf-8")
            self.assertEqual(replay.header_side_names(written), {"blue": "blue", "red": "red"})

    def test_export_replay_corpus_anonymizes_before_round_trip(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            replay_dir = root / "replays"
            match_dir = root / "matches"
            replay_dir.mkdir()
            (replay_dir / "sample.grbr").write_bytes(b"fake")
            fake_bin = root / "mechcore"
            fake_bin.write_text("", encoding="utf-8")
            seen_cmds: list[list[str]] = []

            def fake_run(cmd: list[str], **_kwargs: object) -> subprocess.CompletedProcess[str]:
                seen_cmds.append(cmd)
                to_kind = cmd[cmd.index("--to") + 1]
                out_path = Path(cmd[cmd.index("--to") + 2])
                if len(seen_cmds) == 1:
                    # Initial conversion from native GRBR carries raw player names.
                    out_path.write_text(
                        "kind: match\nblue: {name: RawBlue, tech_loadout: full}\nred: {name: RawRed, tech_loadout: full}\n---\nkind: state\nround: 0\n",
                        encoding="utf-8",
                    )
                elif to_kind == "grbr":
                    # Round-trip reads the anonymized match document.
                    in_text = Path(cmd[cmd.index("convert") + 1]).read_text(encoding="utf-8")
                    self.assertEqual(replay.header_side_names(in_text), {"blue": "blue", "red": "red"})
                    out_path.write_text(in_text, encoding="utf-8")
                else:
                    in_text = Path(cmd[cmd.index("convert") + 1]).read_text(encoding="utf-8")
                    out_path.write_text(in_text, encoding="utf-8")
                return subprocess.CompletedProcess(cmd, 0, stdout="{}", stderr="")

            with mock.patch("mct.corpus.export_replay_corpus.subprocess.run", side_effect=fake_run):
                with mock.patch("mct.corpus.rpc.pack_args", return_value=["--pack", "/tmp/pack"]):
                    with mock.patch("mct.env.data_root", return_value=root):
                        with mock.patch("mct.env.work_root", return_value=root):
                            out = io.StringIO()
                            with contextlib.redirect_stdout(out):
                                rc = export_replay_corpus.main(
                                    [
                                        "--mechcore",
                                        str(fake_bin),
                                        "--version",
                                        "1.0.0",
                                        "--replay-dir",
                                        str(replay_dir),
                                        "--match-dir",
                                        str(match_dir),
                                    ]
                                )

            self.assertEqual(rc, 0)
            self.assertNotIn("--anonymize", seen_cmds[0])
            exported = (match_dir / "sample.yaml").read_text(encoding="utf-8")
            self.assertEqual(replay.header_side_names(exported), {"blue": "blue", "red": "red"})

    def test_tournament_publish_rejects_non_anonymized_match(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tdir = Path(tmp) / "2026-12-20-asia"
            tdir.mkdir()
            bad_match = tdir / "20261220--1.yaml"
            bad_match.write_text(
                "kind: match\nbuild: 1.0.0\nblue: {name: SomeUser}\nred: {name: red}\n---\nkind: state\nround: 1\n",
                encoding="utf-8",
            )
            fake_segments = [
                {"kind": "match", "blue": {"name": "SomeUser"}, "red": {"name": "red"}},
                {"kind": "state", "round": 1},
            ]
            with mock.patch("mct.build_data.configured_build", return_value="1.0.0"):
                with mock.patch("mct.corpus.rpc.find_binary", return_value=Path("/tmp/mechcore")):
                    with mock.patch("mct.corpus.rpc.MechcoreRpc") as mock_rpc:
                        mock_rpc.return_value.__enter__.return_value = mock_rpc.return_value
                        with mock.patch("mct.corpus.replay.read_match", return_value=(fake_segments, "1.0.0")):
                            err = io.StringIO()
                            with contextlib.redirect_stderr(err):
                                with self.assertRaises(SystemExit) as ctx:
                                    tournament_replays.publish_tournaments(tdir, dry_run=True)
            self.assertEqual(ctx.exception.code, 1)
            self.assertIn("non-anonymized blue.name", err.getvalue())


if __name__ == "__main__":
    unittest.main()
