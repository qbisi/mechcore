"""Run with python3 -m unittest discover -s scripts -p test_benchmark_ci.py."""

from contextlib import redirect_stderr
import io
import json
import unittest
from unittest.mock import patch
import zipfile

import benchmark
import benchmark_ci as suite
import benchmark_comment as bot


def timings():
    return {"before": {"samples_ms": [100, 400, 200, 300, 500]},
            "after": {"samples_ms": [150] * 5}}


class ComparisonTests(unittest.TestCase):
    def test_mismatch_isolated_from_later_cases(self):
        reports = [benchmark.ResultMismatch("changed"), OSError("failed")]
        reports.extend(timings() for _ in range(len(suite.CASES) - 2))
        with patch.object(benchmark, "compare", side_effect=reports), redirect_stderr(io.StringIO()):
            results = suite.measure("before", "after")
        table = suite.table(results)
        self.assertEqual(table.count("Results differ"), 1)
        self.assertEqual(table.count("Unavailable"), 1)
        self.assertEqual(table.count("-50.0% | 2.00×"), len(suite.CASES) - 2)
        self.assertIn("13.33 → 26.67", table)  # Four requests per batch.

    def test_only_known_cases_and_finite_samples_are_rendered(self):
        case = next(iter(suite.CASES))
        for bad in ["@someone", True, 0, -1, float("inf"), float("nan")]:
            report = timings()
            report["before"]["samples_ms"][0] = bad
            table = suite.table({case: report, "@someone": timings()})
            self.assertNotIn("@someone", table)
            self.assertNotIn("×", table)


class CommentTests(unittest.TestCase):
    def setUp(self):
        self.meta = dict(number=1, base="a" * 40)
        self.pr = dict(state="open", title="perf(rpc)!: faster", labels=[],
                       head=dict(sha="b" * 40, ref="branch", repo=dict(id=7)),
                       base=dict(sha=self.meta["base"]))
        self.run = dict(id=12, run_number=6, run_attempt=2, head_sha="b" * 40,
                        head_branch="branch", head_repository=dict(id=7),
                        pull_requests=[dict(number=1, base=self.pr["base"])],
                        html_url="https://github.com/example/repo/actions/runs/12")
        self.pages = [[]]
        self.results = {name: timings() for name in suite.CASES}
        self.writes = []
        mock = patch.object(bot, "api", side_effect=self.api)
        mock.start()
        self.addCleanup(mock.stop)

    def api(self, path, *options):
        if path == "actions/runs/12/artifacts?name=perf-2":
            return json.dumps(dict(artifacts=[dict(id=3, size_in_bytes=2000)]))
        if path == "actions/artifacts/3/zip":
            data = io.BytesIO()
            with zipfile.ZipFile(data, "w") as archive:
                archive.writestr("pr.json", json.dumps(self.meta))
                if self.results is not None:
                    archive.writestr("results.json", json.dumps(self.results))
            return data.getvalue()
        if path == "pulls/1":
            return json.dumps(self.pr)
        if path == f"compare/{self.meta['base']}...{self.pr['base']['sha']}?per_page=1":
            return json.dumps(dict(merge_base_commit=dict(sha=self.ancestor)))
        if path == "issues/1/comments?per_page=100":
            self.assertEqual(options, ("--paginate", "--slurp"))
            return json.dumps(self.pages)
        self.writes.append((path, *options))

    def test_fork_label_and_untrusted_text(self):
        self.run["pull_requests"] = []
        self.pr.update(title="fix: other", labels=[dict(name="perf")])
        self.results["@someone"] = timings()
        self.results[next(iter(suite.CASES))]["speedup"] = "@someone"
        bot.publish(self.run)
        write, = self.writes
        self.assertEqual(write[:3], ("issues/1/comments", "-X", "POST"))
        self.assertIn("2.00×", write[-1])
        self.assertNotIn("@someone", write[-1])

    def test_update_only_the_bots_own_comment_even_after_build_failure(self):
        self.results = None
        marker = "<!-- mechcore-perf 6.1 -->"
        self.pages = [[dict(id=4, user=dict(login="someone"), body=marker)],
                      [dict(id=5, user=dict(login="github-actions[bot]"), body=marker)]]
        bot.publish(self.run)
        write, = self.writes
        self.assertEqual(write[:3], ("issues/comments/5", "-X", "PATCH"))
        self.assertIn("Benchmark incomplete", write[-1])

    def test_skip_unrelated_closed_or_superseded_pr(self):
        for change in [dict(state="closed"), dict(title="fix: other"),
                       dict(head={**self.pr["head"], "sha": "c" * 40}),
                       dict(head={**self.pr["head"], "repo": dict(id=8)})]:
            with patch.dict(self.pr, change):
                bot.publish(self.run)
        self.meta["number"] = 2
        bot.publish(self.run)
        self.assertFalse(self.writes)

    def test_auto_merge_before_announcement_keeps_the_measured_base(self):
        self.run["pull_requests"] = []
        self.pr.update(state="closed", merged=True, base=dict(sha="c" * 40))
        self.ancestor = "d" * 40
        bot.publish(self.run)
        self.assertFalse(self.writes)
        self.ancestor = self.meta["base"]
        bot.publish(self.run)
        write, = self.writes
        self.assertEqual(write[:3], ("issues/1/comments", "-X", "POST"))
        self.assertIn("Base `aaaaaaaaaaaa`", write[-1])
        self.pr["head"]["sha"] = "e" * 40
        bot.publish(self.run)
        self.assertEqual(len(self.writes), 1)

    def test_older_attempt_cannot_replace_a_newer_comment(self):
        self.pages = [[dict(id=5, user=dict(login="github-actions[bot]"),
                            body="<!-- mechcore-perf 6.3 -->")]]
        bot.publish(self.run)
        self.assertFalse(self.writes)


if __name__ == "__main__":
    unittest.main()
