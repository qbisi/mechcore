"""Publish the perf workflow's results from the default branch only.

    GH_TOKEN=... python3 scripts/benchmark_comment.py

Reads GITHUB_EVENT_PATH and GITHUB_REPOSITORY in the workflow_run job.
The PR supplies data only. Never unpack its artifact into the checkout.
"""

import io
from itertools import chain
import json
import os
from pathlib import Path
import re
import subprocess
import zipfile

from benchmark_ci import table


MARKER = re.compile(r"<!-- mechcore-perf (\d+)\.(\d+) -->")
MAX_BYTES = 256 * 1024


def api(path, *options):
    endpoint = f"repos/{os.environ['GITHUB_REPOSITORY']}/{path}"
    return subprocess.check_output(["gh", "api", endpoint, *options])


def report(run):
    name = f"perf-{run['run_attempt']}"
    artifacts = json.loads(api(f"actions/runs/{run['id']}/artifacts?name={name}"))["artifacts"]
    if not artifacts:  # A skipped job, e.g. an edit to the PR body.
        return None
    artifact, = artifacts
    if artifact["size_in_bytes"] > MAX_BYTES:
        raise ValueError("unexpected benchmark artifact size")
    data = api(f"actions/artifacts/{artifact['id']}/zip")
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        if any(entry.file_size > MAX_BYTES for entry in archive.infolist()):
            raise ValueError("unexpected benchmark report size")
        meta = json.loads(archive.read("pr.json"))
        results = json.loads(archive.read("results.json")) if "results.json" in archive.namelist() else {}
    if not isinstance(meta, dict) or not isinstance(results, dict):
        raise ValueError("invalid benchmark report")
    return meta, results


def current(run, number, base):
    # GitHub may omit the PR association for forks. Even then, bind the
    # artifact's proposed number to the actual run's repository, ref and SHA.
    if type(number) is not int or number < 1 or not run["head_repository"]:
        return False
    if not isinstance(base, str) or not re.fullmatch("[0-9a-f]{40}", base):
        return False
    if run["pull_requests"] and not any(pr["number"] == number for pr in run["pull_requests"]):
        return False
    pr = json.loads(api(f"pulls/{number}"))
    head = pr["head"]
    # The gate can merge the PR while the optional release builds are running.
    # A closed, unmerged PR and a superseded head still get no comment.
    if not (
        (pr["state"] == "open" or pr.get("merged"))
        and head["sha"] == run["head_sha"]
        and head["ref"] == run["head_branch"]
        and (head["repo"] or {}).get("id") == run["head_repository"]["id"]
        and (
            re.match(r"perf(?:\([^()]+\))?!?:", pr["title"], re.I) is not None
            or any(label["name"].lower() == "perf" for label in pr["labels"])
        )
    ):
        return False
    target = pr["base"]["sha"]
    if base == target:
        return True
    # The target branch can advance before publication. Only report an
    # earlier base if it is an ancestor of the current target.
    comparison = json.loads(api(f"compare/{base}...{target}?per_page=1"))
    return comparison["merge_base_commit"]["sha"] == base


def publish(run):
    data = report(run)
    if data is None:
        return
    meta, results = data
    number, base = meta["number"], meta["base"]
    if not current(run, number, base):
        print("Skipping a stale or unrelated comparison.")
        return

    attempt = (run["run_number"], run["run_attempt"])
    body = (
        f"<!-- mechcore-perf {attempt[0]}.{attempt[1]} -->\n"
        "### Mechcore performance · informational\n\n"
        f"Base `{base[:12]}` → PR `{run['head_sha'][:12]}` · "
        f"[Run and samples]({run['html_url']})\n\n"
    )
    body += table(results) if results else "Benchmark incomplete. See the workflow run for details."
    path = f"issues/{number}/comments"
    pages = json.loads(api(f"{path}?per_page=100", "--paginate", "--slurp"))
    for comment in chain.from_iterable(pages):
        match = MARKER.match(comment["body"] or "")
        if match and comment["user"]["login"] == "github-actions[bot]":
            if tuple(map(int, match.groups())) > attempt:
                return
            api(f"issues/comments/{comment['id']}", "-X", "PATCH", "-f", f"body={body}")
            return
    api(path, "-X", "POST", "-f", f"body={body}")


if __name__ == "__main__":
    event = json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text(encoding="utf-8"))
    publish(event["workflow_run"])
