"""Exercise the recording scheduler without the game or a YAML parser."""

from contextlib import redirect_stderr, redirect_stdout
import importlib.util
import io
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch


SPEC = importlib.util.spec_from_file_location("record_fights", Path(__file__).with_name("record-fights.py"))
rf = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(rf)


class RecordFightsTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.output = self.root / "out"
        self.state = self.root / "state.json"
        self.binary = self.root / "mechcore"
        self.binary.write_bytes(b"test binary")
        self.tools_binary = self.root / "mechcore-tools"
        self.tools_binary.write_bytes(b"test tools binary")
        (self.root / "GAME_VERSION").write_text("test-build\n")
        self.fight = self.root / "tests/one/fight.yaml"
        self.fight.parent.mkdir(parents=True)
        self.original = b"# template\noriginal fixture\n"
        self.fight.write_bytes(self.original)
        self.template = dict(game_build="test-build", mcfr_format="format",
                             hash_profile="profile", sql_blake3="original-query")
        self.candidate = "# template\nverified candidate\n"
        self.differences = []
        self.converted = []
        self.launches = 0
        self.failure = None
        for mock in (patch.object(rf, "ROOT", self.root), patch.object(rf, "run", side_effect=self.run_cli)):
            mock.start()
            self.addCleanup(mock.stop)

    def run_cli(self, command):
        def result(returncode=0, **fields):
            return subprocess.CompletedProcess(command, returncode, json.dumps(fields), "")

        verb = command[1]
        if verb == "game":
            self.assertEqual(Path(command[0]), self.tools_binary)
            self.assertEqual(command[2:], ["launch", "--level", "0"])
            self.launches += 1
            return result(3 if self.failure == "launch" else 0)
        if verb == "convert":
            backend = "game" if Path(command[0]) == self.tools_binary else "simulator"
            if self.failure == "interrupt" and backend == "simulator":
                raise KeyboardInterrupt
            self.converted.append(backend)
            if backend == "game":
                self.assertEqual(command[command.index("--level") + 1], "0")
            Path(command[command.index("mcfr") + 1]).write_bytes(backend.encode())
            return result()
        if verb == "diff":
            self.assertEqual(len(command), 4)
            self.assertEqual(Path(command[2]).read_bytes(), b"game")
            self.assertEqual(Path(command[3]).read_bytes(), b"simulator")
            return result({"SIM_DIFF": 1, "DIFF_ERR": 3}.get(self.failure, 0))
        self.assertEqual(verb, "verify")
        report = dict(schema="mechcore.verify-result", valid=True, kind="fight", source="game")
        if "--candidate" in command:
            report["template"] = self.template
            if self.failure == "source":
                report["source"] = "simulator"
            if "--game-recording" in command:
                for backend in ("game", "simulator"):
                    path = Path(command[command.index(f"--{backend}-recording") + 1])
                    self.assertEqual(path.read_bytes(), backend.encode())
                if self.failure == "CANDIDATE_ERR":
                    return result(1, error="unexpectedly empty SQL result")
                if self.failure == "lost-query":
                    report["template"] = {**self.template, "sql_blake3": "different"}
                report.update(candidate=self.candidate, differences=self.differences)
        else:
            staged = Path(command[-1])
            self.assertNotEqual(staged, self.fight)
            self.assertEqual(staged.read_text(), self.candidate)
            if self.failure == "VERIFY_ERR":
                return result(1, error="mismatched assertion")
            if self.failure == "concurrent-edit":
                self.fight.write_bytes(b"other edit")
        return result(**report)

    def update(self, *args):
        with redirect_stdout(io.StringIO()):
            return rf.main(["--update", "--mechcore", str(self.binary),
                            "--mechcore-tools", str(self.tools_binary),
                            "--out", str(self.output),
                            "--state", str(self.state), str(self.fight), *args])

    def entry(self, path=None):
        return json.loads(self.state.read_text())[rf.rel_key(path or self.fight)]

    def assert_preserved(self, status):
        entry = self.entry()
        self.assertEqual(entry["status"], status)
        self.assertEqual(self.fight.read_bytes(), self.original)
        self.assertEqual(list(self.fight.parent.glob("*.yaml")), [self.fight])
        attempt = self.output / entry["attempt"]
        self.assertEqual((attempt / "fight.game.mcfr").read_bytes(), b"game")
        self.assertEqual((attempt / "fight.sim.mcfr").read_bytes(), b"simulator")

    def test_failure_list_and_no_stripping(self):
        report = self.root / "failures.jsonl"
        report.write_text('{"valid":false,"path":"a.yaml"}\n{"valid":true,"path":"b.yaml"}\na.yaml\n')
        args = rf.parse_arguments(["--from-failures", str(report)])
        self.assertEqual(rf.resolve_fights(args), [self.root / "a.yaml"])
        with redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            rf.parse_arguments(["--update", "--strip-asserts"])

    def test_refuses_a_simulator_template_before_recording(self):
        self.failure = "source"
        self.assertEqual(self.update(), 1)
        self.assertFalse(self.converted)
        self.assertEqual(self.launches, 0)
        self.assertEqual(self.fight.read_bytes(), self.original)

    def test_an_unavailable_adapter_stops_publication_before_recording(self):
        self.failure = "launch"
        self.assertEqual(self.update(), 1)
        self.assertEqual(self.launches, 1)
        self.assertEqual(self.converted, [])
        self.assertEqual(self.fight.read_bytes(), self.original)
        self.assertEqual(self.entry()["status"], "GAME_ERR")

    def test_launch_preflight_stops_the_batch_and_resumes_with_the_same_inputs(self):
        other = self.fight.with_name("later.yaml")
        other.write_bytes(self.original)
        self.failure = "launch"
        self.assertEqual(self.update(str(other)), 1)
        self.assertEqual(self.launches, 1)
        self.assertNotIn(rf.rel_key(other), json.loads(self.state.read_text()))
        self.assertEqual(other.read_bytes(), self.original)
        self.failure = None
        self.assertEqual(self.update(str(other)), 0)
        self.assertEqual(self.launches, 2)
        self.assertEqual(self.converted, ["game", "simulator"] * 2)

    def test_differences_tool_errors_and_bad_answers_preserve_evidence(self):
        for failure in ("SIM_DIFF", "DIFF_ERR", "CANDIDATE_ERR", "lost-query", "VERIFY_ERR"):
            with self.subTest(failure=failure):
                self.failure = failure
                self.assertEqual(self.update(), 1)
                self.assert_preserved("CANDIDATE_ERR" if failure == "lost-query" else failure)
        self.assertEqual(self.converted, ["game", "simulator"])

    def test_review_is_specific_to_the_change_and_reuses_both_recordings(self):
        self.differences = [dict(path="/asserts/0/rows/0/0", expected=1, actual=2)]
        self.assertEqual(self.update(), 1)
        self.assert_preserved("NEEDS_REVIEW")
        token = self.entry()["review"]
        review = json.loads((self.output / self.entry()["attempt"] / "review.json").read_text())
        self.assertEqual(review["differences"], self.differences)
        self.candidate += "different answer\n"
        self.assertEqual(self.update("--accept", token), 1)
        self.assert_preserved("NEEDS_REVIEW")
        self.assertEqual(self.update("--accept", self.entry()["review"]), 0)
        self.assertEqual(self.fight.read_text(), self.candidate)
        self.assertEqual(self.converted, ["game", "simulator"])
        self.assertFalse(list(self.output.rglob("*.mcfr")))

    def test_interruption_and_resume(self):
        self.failure = "interrupt"
        with self.assertRaises(KeyboardInterrupt):
            self.update()
        self.assertEqual(self.entry()["status"], "RECORDED_GAME")
        self.assertEqual(self.fight.read_bytes(), self.original)
        self.failure = None
        self.assertEqual(self.update(), 0)
        self.assertEqual(self.update(), 0)
        self.assertEqual(self.converted, ["game", "simulator"])

    def test_resume_refuses_a_changed_recording(self):
        self.failure = "SIM_DIFF"
        self.assertEqual(self.update(), 1)
        game = self.output / self.entry()["attempt"] / "fight.game.mcfr"
        game.write_bytes(b"modified")
        self.failure = None
        self.assertEqual(self.update(), 1)
        self.assertEqual(self.entry()["status"], "STATE_ERR")
        self.assertEqual(self.update("--force"), 0)
        self.assertEqual(game.read_bytes(), b"modified")

    def test_success_cache_tracks_versions_binary_inputs_and_sql(self):
        self.state.write_text(json.dumps({rf.rel_key(self.fight): {"status": "UPDATED_OK"}}))
        self.assertEqual(self.update(), 0)
        self.assertEqual(self.update(), 0)
        self.fight.write_bytes(b"changed")
        self.assertEqual(self.update(), 0)
        self.template["sql_blake3"] = "changed-query"
        self.assertEqual(self.update(), 0)
        self.template["hash_profile"] = "next-profile"
        self.assertEqual(self.update(), 0)
        self.template["mcfr_format"] = "next-format"
        self.assertEqual(self.update(), 0)
        self.binary.write_bytes(b"new executable")
        self.assertEqual(self.update(), 0)
        (self.root / "libmechcore_adapter.dylib").write_bytes(b"new adapter")
        self.assertEqual(self.update(), 0)
        (self.root / "GAME_VERSION").write_text("new-build")
        self.template["game_build"] = "new-build"
        self.assertEqual(self.update(), 0)
        self.assertEqual(self.converted, ["game", "simulator"] * 8)

    def test_same_stem_distinct_attempts(self):
        other = self.root / "tests/two/fight.yaml"
        other.parent.mkdir(parents=True)
        other.write_bytes(self.original)
        self.assertEqual(self.update(str(other), "--keep-mcfr"), 0)
        self.assertNotEqual(self.entry()["attempt"], self.entry(other)["attempt"])
        self.assertEqual(len(list(self.output.rglob("*.mcfr"))), 4)
        self.assertEqual(other.read_text(), self.candidate)
        self.assertEqual(self.launches, 1)
        self.assertEqual(self.update(str(other), "--keep-mcfr"), 0)
        self.assertEqual(self.launches, 1)

    def test_replace_failure_keeps_original_recordings_and_permissions(self):
        replace = os.replace
        self.fight.chmod(0o640)

        def fail_replace(src, dst):
            if dst == self.fight:
                self.assertEqual(src.parent, dst.parent)
                self.assertEqual(self.fight.read_bytes(), self.original)
                raise OSError("out of space")
            replace(src, dst)

        with patch.object(rf.os, "replace", side_effect=fail_replace):
            self.assertEqual(self.update(), 1)
        self.assert_preserved("TOOL_ERR")
        self.assertEqual(self.update(), 0)
        self.assertEqual(self.fight.stat().st_mode & 0o777, 0o640)
        self.assertEqual(self.converted, ["game", "simulator"])

    def test_interruption_after_rename_recovers_published_output(self):
        replace = os.replace

        def interrupt(src, dst):
            replace(src, dst)
            if dst == self.fight:
                raise KeyboardInterrupt

        with patch.object(rf.os, "replace", side_effect=interrupt), self.assertRaises(KeyboardInterrupt):
            self.update()
        self.assertEqual(self.entry()["status"], "PUBLISHING")
        self.assertEqual(self.update(), 0)
        self.assertEqual(self.entry()["status"], "UPDATED_OK")
        self.assertEqual(self.converted, ["game", "simulator"])

    def test_concurrent_edit_is_never_overwritten(self):
        self.failure = "concurrent-edit"
        self.assertEqual(self.update(), 1)
        self.assertEqual(self.entry()["status"], "INPUT_ERR")
        self.assertEqual(self.fight.read_bytes(), b"other edit")


if __name__ == "__main__":
    unittest.main()
