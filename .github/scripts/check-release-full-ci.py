#!/usr/bin/env python3
"""Let a release publish only a tree that full CI passed on.

`record` runs as the last job of a full Tests or Kotlin SDK run. When the jobs it
needs passed, it names an artifact after the git tree that was checked out.

`verify` runs first in release.yml. It looks for those artifacts under the tree
being released. The name only says where to look: the run that uploaded it has to
have checked out that tree, as GitHub tells it, and its record job has to have
succeeded. Trees, not commits: a pull request run tests a merge commit that no
branch holds, and a squash merge gives a commit nothing ran on, but both have the
tree of what is released.

A `-dev` release is only warned about. Every other one fails without both passes.
"""
import argparse
import http.client
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time
import urllib.request


# Each kind of pass: the name of its workflow, and the workflow files a run that
# holds it can have been started from.
WORKFLOWS = {
    "tests": ("Tests", (".github/workflows/tests.yml", ".github/workflows/full-ci.yml")),
    "kotlin": ("Build and test Kotlin SDK",
               (".github/workflows/kotlin-sdk-build.yml", ".github/workflows/full-ci.yml")),
}
# The name of the job that records each kind of pass. A workflow that calls another
# one lists it as `<calling job> / <name>`.
RECORD_JOBS = {"tests": "Record a full Tests pass", "kotlin": "Record a full Kotlin SDK pass"}
# A run after a merge tests only what changed, so it records nothing.
EVENTS = ("pull_request", "schedule", "workflow_dispatch")
# The jobs of tests.yml that a full run skips: the ARM64 check runs only when its
# image requirements change, and the wallet tests only instead of the workspace.
SKIPPABLE = ("rs-arm64-image-tests", "rs-wallet-tests")


def head_tree():
    return subprocess.check_output(["git", "rev-parse", "HEAD^{tree}"], text=True).strip()


def artifact_name(kind, tree):
    return f"full-ci-{kind}-{tree}"


def record(kind, needs, tree):
    """Return the artifact to upload, or nothing when a job did not pass."""
    unmet = sorted(
        f"{job} ({need['result']})" for job, need in needs.items()
        if need["result"] != "success" and not (job in SKIPPABLE and need["result"] == "skipped")
    )
    if unmet or not needs:
        # The run stays green, on a fork for one, so say that it proves nothing.
        print(f"::warning::Not recording a full CI pass: {', '.join(unmet) or 'no job ran'}")
        return ""
    return artifact_name(kind, tree)


def checked_out(api, repository, run):
    """Return the commit the run checked out, or None when GitHub does not say.

    The `head_sha` of a pull request run is the branch head, but the run checks
    out its merge with the base branch. Only the reusable workflows the run
    refers to carry that commit.
    """
    if run["event"] != "pull_request":
        return run["head_sha"]
    commits = {
        called["sha"] for called in run.get("referenced_workflows") or []
        if called["path"].startswith(f"{repository}/.github/workflows/")
        and re.fullmatch(r"refs/pull/\d+/merge", called.get("ref") or "")
    }
    return commits.pop() if len(commits) == 1 else None


def recorded(api, run, kind):
    """Whether the record job of this kind succeeded in any attempt of the run."""
    page = 1
    while True:
        jobs = api(f"actions/runs/{run['id']}/jobs?filter=all&per_page=100&page={page}")["jobs"]
        if any(job["conclusion"] == "success" and job["name"].split(" / ")[-1] == RECORD_JOBS[kind] for job in jobs):
            return True
        if len(jobs) < 100:
            return False
        page += 1


def proves(api, repository, kind, tree, run):
    """Whether the run is a full pass of this kind on this tree.

    The conclusion of the whole run is not asked for: a later attempt, or the
    other workflow that full-ci.yml calls, can fail without undoing the pass.
    """
    # A fork's run can upload an artifact of any name.
    if (run["event"] not in EVENTS
            or run["path"].partition("@")[0] not in WORKFLOWS[kind][1]
            or (run["head_repository"] or {}).get("full_name") != repository):
        return False
    commit = checked_out(api, repository, run)
    return (commit is not None
            and api(f"git/commits/{commit}")["tree"]["sha"] == tree
            and recorded(api, run, kind))


def passed_run(api, repository, kind, tree):
    """Return the URL of a run that passed on this tree, or None."""
    listed = api(f"actions/artifacts?name={artifact_name(kind, tree)}&per_page=100")
    unreadable = None
    for artifact in listed["artifacts"]:
        if artifact["expired"]:
            continue
        try:
            run = api(f"actions/runs/{artifact['workflow_run']['id']}")
            if proves(api, repository, kind, tree, run):
                return run["html_url"]
        except Exception as error:  # Another run may still be readable and prove it.
            unreadable = error
    if unreadable:
        raise unreadable
    return None


def is_dev(tag):
    return tag.partition("-")[2].partition(".")[0] == "dev"


def summarize(env, text):
    if env.get("GITHUB_STEP_SUMMARY"):
        with open(env["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as handle:
            handle.write(text + "\n")


def verify(env, api, tree):
    tag = env["TAG"]
    if env["EVENT_NAME"] == "workflow_dispatch":
        if tag.startswith("npm-test:"):
            print("An NPM dry run publishes nothing, so it needs no CI pass")
            return 0
        # Only a dispatch has the input; a published release cannot skip.
        if env.get("SKIP_CI_GATE") == "true":
            message = f"skip_ci_gate is set: {tag} is built without proof that full CI passed"
            print(f"::warning::{message}")
            summarize(env, f"## Full CI gate skipped\n\n{message}.")
            return 0

    lines, problems = [], []
    # Whatever goes wrong, the pass is not proven: a dev release still goes ahead,
    # and any other one stops.
    try:
        released = tree()
        for kind, (workflow, _) in WORKFLOWS.items():
            url = passed_run(api, env["GITHUB_REPOSITORY"], kind, released)
            if url:
                lines.append(f"- {workflow}: {url}")
            else:
                problems.append(f"No full CI pass of {workflow} for tree {released}")
    except Exception as error:
        problems.append(f"Could not check for a full CI pass: {type(error).__name__}: {error}")

    if not problems:
        print(f"Full CI passed on the tree of {tag}")
        summarize(env, "\n".join([f"## Full CI passed for {tag}", "", *lines]))
        return 0

    advisory = is_dev(tag)
    level = "warning" if advisory else "error"
    for problem in problems:
        print(f"::{level}::{problem}")
    remedy = (
        "This is a dev release, so it goes ahead." if advisory else
        f"Start `gh workflow run tests.yml --ref {tag}` and `gh workflow run kotlin-sdk-build.yml --ref {tag}`,"
        " and re-run the failed jobs of this release once both runs are green."
    )
    summarize(env, "\n".join([
        f"## Full CI {'warning' if advisory else 'gate failed'} for {tag}", "",
        *[f"- {problem}" for problem in problems], *lines, "", remedy,
    ]))
    return 0 if advisory else 1


def github_api(path):
    url = f"{os.environ['GITHUB_API_URL']}/repos/{os.environ['GITHUB_REPOSITORY']}/{path}"
    request = urllib.request.Request(url, headers={
        "Accept": "application/vnd.github+json",
        "Authorization": "Bearer " + os.environ["GH_TOKEN"],
    })
    for attempt in range(1, 4):
        try:
            with urllib.request.urlopen(request, timeout=30) as response:
                return json.load(response)
        except (OSError, ValueError, http.client.HTTPException):
            if attempt == 3:
                raise
            time.sleep(2 * attempt)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("verify")
    recording = commands.add_parser("record")
    recording.add_argument("--kind", choices=sorted(WORKFLOWS), required=True)
    recording.add_argument("--needs", required=True, help="the `needs` context of the job, as JSON")
    args = parser.parse_args()
    if args.command == "verify":
        return verify(os.environ, github_api, head_tree)

    tree = head_tree()
    name = record(args.kind, json.loads(args.needs), tree)
    if name:
        path = Path(os.environ["RUNNER_TEMP"]) / "full-ci.json"
        path.write_text(json.dumps(
            {"tree": tree, "sha": os.environ["GITHUB_SHA"], "run_id": os.environ["GITHUB_RUN_ID"]}
        ), encoding="utf-8")
        with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as handle:
            handle.write(f"name={name}\npath={path}\n")
        print(f"Recording {name}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
