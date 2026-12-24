#!/usr/bin/env python3
"""Decide which jobs of the Tests workflow a run starts.

Three tiers, described in book/src/contributing/ci-tiers.md:

- `pr`: what can fail because of the pull request's own changes.
- `push`: after a merge, the Rust and Swift suites again, on everything merged
  since the branch was last green. It finds what two pull requests break
  together.
- `daily`: everything, on the nightly schedule and on manual runs.

`base` prints the tier and, on a push, the commit to compare with. `plan` turns
the paths-filter results into one output per job.
"""
import argparse
import json
import os
import subprocess
import sys
import urllib.request


DAILY_EVENTS = ("schedule", "workflow_dispatch")
SUITE = {"name": "Test Suite", "command": "test:suite", "batch_index": 0, "batch_total": 0}
BROWSER_SUITES = [
    {"name": f"Test Suite in browser ({index + 1})", "command": "test:browsers", "batch_index": index, "batch_total": 2}
    for index in range(2)
]
DASHMATE_LOCAL = {
    "name": "Local network",
    "test-pattern": "test/e2e/localNetwork.spec.js",
    "restore_local_network_data": True,
}
DASHMATE_TESTNET = [
    {"name": name, "test-pattern": f"test/e2e/{spec}.spec.js", "restore_local_network_data": False}
    for name, spec in (("Testnet fullnode", "testnetFullnode"), ("Testnet Evonode", "testnetEvonode"))
]


def tier_of(event):
    if event in DAILY_EVENTS:
        return "daily"
    return "push" if event == "push" else "pr"


def is_ancestor(commit):
    return subprocess.run(["git", "merge-base", "--is-ancestor", commit, "HEAD"], stderr=subprocess.DEVNULL).returncode == 0


def last_green(runs, contained=is_ancestor):
    """Return the newest commit whose run of this workflow passed, if HEAD holds it.

    A push run tests what changed since then rather than what one push changed:
    runs are dropped while another is in progress, and a failure must stay
    red until it is fixed, not until the next unrelated push. A run for a pull
    request from the branch says nothing about the branch itself.
    """
    for run in runs:
        if run["event"] in ("push", *DAILY_EVENTS) and contained(run["head_sha"]):
            return run["head_sha"]
    return ""


def passed_runs(branch):
    url = (
        f"{os.environ['GITHUB_API_URL']}/repos/{os.environ['GITHUB_REPOSITORY']}/actions/workflows/tests.yml/runs"
        f"?branch={branch}&status=success&per_page=50"
    )
    request = urllib.request.Request(url, headers={
        "Accept": "application/vnd.github+json",
        "Authorization": "Bearer " + os.environ["GH_TOKEN"],
    })
    with urllib.request.urlopen(request, timeout=30) as response:
        return json.load(response)["workflow_runs"]


def plan(tier, base, changed, rust_packages):
    """Return the outputs of the `changes` job.

    `changed` holds the filters of package-filters/ci-tiers.yml that matched, and
    `version` for a new platform version, which is tested like a release. A push
    with no green run to compare with counts as a change to everything.
    """
    daily = tier == "daily"
    unknown = tier == "push" and not base

    def when(*names):
        return daily or unknown or any(name in changed for name in names)

    # A pull request that changes what these jobs test starts them. A push
    # leaves them to the nightly run.
    def off_push(*names):
        return daily or (tier == "pr" and any(name in changed for name in names))

    suites = [SUITE] if off_push("version", "legacy-js-sdk", "test-suite", "e2e") else []
    suites += BROWSER_SUITES if off_push("version", "test-suite") else []
    dashmate = [DASHMATE_LOCAL] if off_push("version", "dashmate-network", "e2e") else []
    dashmate += DASHMATE_TESTNET if off_push("version") else []
    return {
        "rust": when("rust-inputs") or rust_packages != [],
        "rust-wasm": off_push("rust-wasm", "rust-wasm-check"),
        "rust-wasm-tests": off_push("rust-wasm"),
        "swift-sdk-changed": when("swift-sdk"),
        "swift-schema": when("swift-schema"),
        "js": off_push("js"),
        "js-everything": off_push("js-everything"),
        "js-dependencies": off_push("js-dependencies"),
        "test-suites": suites,
        "dashmate-e2e": dashmate,
        "functional": off_push("version", "functional"),
        "release-scripts": off_push("release-scripts"),
    }


def write(values):
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as handle:
        for name, value in values.items():
            text = value if isinstance(value, str) else json.dumps(value, separators=(",", ":"))
            handle.write(f"{name}={text}\n")
            print(f"{name}: {text}")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("command", choices=["base", "plan"])
    command = parser.parse_args().command
    if command == "base":
        tier, base = tier_of(os.environ["EVENT_NAME"]), ""
        if tier == "push":
            try:
                base = last_green(passed_runs(os.environ["GITHUB_REF_NAME"]))
            except (OSError, ValueError, KeyError) as error:
                print(f"::warning::Could not find the branch's last green run, so everything counts as changed: {error}")
        write({"tier": tier, "base": base})
    else:
        changed = json.loads(os.environ["CHANGED"] or "[]")
        if os.environ["VERSION_CHANGED"] == "true":
            changed.append("version")
        write(plan(
            os.environ["TIER"],
            os.environ["BASE"],
            changed,
            json.loads(os.environ["RUST_PACKAGES"] or "[]"),
        ))
    return 0


if __name__ == "__main__":
    sys.exit(main())
