#!/usr/bin/env python3
"""Decide which jobs of the Tests workflow a run starts.

Three tiers, described in book/src/contributing/ci-tiers.md:

- `pr`: what can fail because of the pull request's own changes.
- `push`: after a merge, the Rust and Swift suites again, on everything merged
  since the branch was last green. It finds what two pull requests break
  together.
- `daily`: everything, on the nightly schedule, on manual runs, and on a pull
  request that sets a new platform version or carries the `full-ci` label.

`base` prints the tier and, on a push, the commit to compare with. `plan` turns
the paths-filter results into one output per job. `kotlin` says whether the
Kotlin SDK workflow builds.
"""
import argparse
import http.client
import json
import os
import re
import subprocess
import sys
import urllib.request


DAILY_EVENTS = ("schedule", "workflow_dispatch")
FULL_CI_LABEL = "full-ci"
# A line a diff of the root Cargo.toml adds for the platform version itself.
NEW_VERSION = re.compile(r"^\+version\s*=", re.MULTILINE)
# What the Kotlin SDK workflow builds for on a pull request: its own sources and
# the JNI crate. A change to another Rust crate that breaks the JNI crate's build
# fails the Rust workspace job, which compiles it too.
KOTLIN_PATHS = re.compile(
    r"""
    packages/kotlin-sdk/ (?! .* \.md$ )
    | packages/rs-unified-sdk-jni/
    | \.github/actions/rust/
    | \.github/ (?: workflows/kotlin-sdk-build\.yml | scripts/kotlin-instrumented-tests\.sh
                  | scripts/runner-image\.py | runner-requirements\.json ) $
    """,
    re.VERBOSE,
)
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


def api(path):
    url = f"{os.environ['GITHUB_API_URL']}/repos/{os.environ['GITHUB_REPOSITORY']}/{path}"
    request = urllib.request.Request(url, headers={
        "Accept": "application/vnd.github+json",
        "Authorization": "Bearer " + os.environ["GH_TOKEN"],
    })
    with urllib.request.urlopen(request, timeout=30) as response:
        return json.load(response)


def passed_runs(branch):
    return api(f"actions/workflows/tests.yml/runs?branch={branch}&status=success&per_page=50")["workflow_runs"]


def pull_request_labels(number):
    return [label["name"] for label in api(f"issues/{number}/labels?per_page=100")]


def new_version(base, git):
    try:
        diff = git(["git", "diff", f"{base}...HEAD", "--", "Cargo.toml"], text=True, errors="replace")
    except (OSError, subprocess.CalledProcessError) as error:
        print(f"::warning::Could not diff Cargo.toml, so the platform version counts as changed: {error}")
        return True
    return NEW_VERSION.search(diff) is not None


def full_ci_requested(env, git=subprocess.check_output, labels=pull_request_labels):
    """Whether a pull request runs everything.

    The labels are also read from the API: a re-run replays the event it started
    with, and the run for `opened` can start after the one for `labeled`.
    """
    # Without regard to case, as the `==` of full-ci.yml compares it.
    names = {name.lower() for name in json.loads(env.get("PR_LABELS") or "[]")}
    if FULL_CI_LABEL not in names:
        try:
            names |= {name.lower() for name in labels(env["PR_NUMBER"])}
        except (OSError, ValueError, KeyError, http.client.HTTPException) as error:
            print(f"::warning::Could not read the pull request's labels: {error}")
    return FULL_CI_LABEL in names or new_version(env["BASE_SHA"], git)


def kotlin_build(env, git=subprocess.check_output, requested=full_ci_requested):
    """Whether the Kotlin SDK workflow builds: always, but for some pull requests."""
    if env["EVENT_NAME"] != "pull_request" or requested(env):
        return True
    command = ["git", "diff", "--no-renames", "--name-only", "-z", f"{env['BASE_SHA']}...HEAD"]
    try:
        changed = git(command, text=True)
    except (OSError, subprocess.CalledProcessError) as error:
        print(f"::warning::Could not list the changed files, so the Kotlin SDK is built: {error}")
        return True
    return any(KOTLIN_PATHS.match(path) for path in changed.split("\0"))


def plan(tier, base, changed, rust_packages):
    """Return the outputs of the `changes` job.

    `changed` holds the filters of package-filters/ci-tiers.yml that matched. A
    push with no green run to compare with counts as a change to everything.
    """
    daily = tier == "daily"
    unknown = tier == "push" and not base

    def when(*names):
        return daily or unknown or any(name in changed for name in names)

    # A pull request that changes what these jobs test starts them. A push
    # leaves them to the nightly run.
    def off_push(*names):
        return daily or (tier == "pr" and any(name in changed for name in names))

    suites = [SUITE] if off_push("legacy-js-sdk", "test-suite", "e2e") else []
    suites += BROWSER_SUITES if off_push("test-suite") else []
    platform_e2e = ""
    if off_push("e2e", "platform-e2e"):
        platform_e2e = "full" if daily else "smoke"
    dashmate = [DASHMATE_LOCAL] if off_push("dashmate-network", "e2e") else []
    dashmate += DASHMATE_TESTNET if daily else []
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
        "platform-e2e": platform_e2e,
        "dashmate-e2e": dashmate,
        "functional": off_push("functional"),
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
    parser.add_argument("command", choices=["base", "plan", "kotlin"])
    command = parser.parse_args().command
    if command == "base":
        tier, base = tier_of(os.environ["EVENT_NAME"]), ""
        if tier == "push":
            try:
                base = last_green(passed_runs(os.environ["GITHUB_REF_NAME"]))
            except (OSError, ValueError, KeyError) as error:
                print(f"::warning::Could not find the branch's last green run, so everything counts as changed: {error}")
        if tier == "pr" and full_ci_requested(os.environ):
            tier = "daily"
        write({"tier": tier, "base": base, "full": "true" if tier == "daily" else "false"})
    elif command == "kotlin":
        write({"build": "true" if kotlin_build(os.environ) else "false"})
    else:
        write(plan(
            os.environ["TIER"],
            os.environ["BASE"],
            json.loads(os.environ["CHANGED"] or "[]"),
            json.loads(os.environ["RUST_PACKAGES"] or "[]"),
        ))
    return 0


if __name__ == "__main__":
    sys.exit(main())
