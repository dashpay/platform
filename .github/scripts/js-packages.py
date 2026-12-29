#!/usr/bin/env python3
"""Plan and run the JS package lint and test jobs of the Tests workflow.

`plan` picks the packages to lint and test from the paths-filter results and
groups them into jobs. Every job pays for a checkout, Node setup and the build
artifact download, which for most packages takes longer than their tests or
ESLint, so one job lints every package and the packages are tested in the
GROUPS below. A package in no group keeps a job of its own.

`run` lets Yarn run up to four lints or Node-only suites at once. Browser
and Docker tests take turns so they can reuse ports and services. Both
paths run every selected package even when one fails.
"""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys


ROOT = Path(__file__).resolve().parents[2]
FILTER = ROOT / ".github/package-filters/js-packages-no-workflows.yml"
NODE_ONLY = "Node-only packages"

# Each group's packages share one test job. Split the Karma packages so
# neither browser group takes longer than the Docker integration tests.
GROUPS = (
    # DAPI starts Dash Core through dp-services-ctl, which needs the Docker
    # socket just like Dashmate's integration tests.
    ("Docker packages", (
        "@dashevo/dapi",
        "dashmate",
    )),
    # Tests that run in Node alone: no karma browser run and no Docker.
    # tests/test_js_packages.py checks each one's scripts and dependencies.
    (NODE_ONLY, (
        "@dashevo/wallet-utils-contract",
        "@dashevo/token-history-contract",
        "@dashevo/document-history-contract",
        "@dashevo/keyword-search-contract",
        "@dashevo/app-connect-contract",
        "@dashevo/moderation-charters-contract",
        "@dashevo/decision-proposals-contract",
        "@dashevo/token-market-contract",
        "@dashevo/key-exchange-contract",
        "@dashevo/dashpay-contract",
        "@dashevo/masternode-reward-shares-contract",
        "@dashevo/withdrawals-contract",
        "@dashevo/dpns-contract",
        "@dashevo/grpc-common",
        "@dashevo/dapi-grpc",
        "@dashevo/dash-spv",
        "wasm-drive-verify",
    )),
    ("Evo SDK packages", (
        "@dashevo/evo-sdk",
        "@dashevo/wasm-sdk",
        "@dashevo/wasm-dpp2",
    )),
    ("legacy SDK packages", (
        "dash",
        "@dashevo/wallet-lib",
        "@dashevo/dapi-client",
        "@dashevo/wasm-dpp",
    )),
)

TEST_COMMANDS = {
    # The default command also runs the E2E tests. The integration tests need
    # Docker, which the GitHub-hosted runner has, but not a live network.
    "dashmate": "test:ci",
}


def packages_in_filter(path=FILTER):
    """Return the top-level package names of a paths-filter file, in order."""
    names = []
    for line in Path(path).read_text().splitlines():
        match = re.match(r"(?:'([^']+)'|([^\s#'-][^\s:]*)):", line)
        if match:
            names.append(match.group(1) or match.group(2))
    return names


def select(tier, every, js_changed, changed, changed_direct, known):
    """Return the packages to test and, of those, the packages to lint.

    The daily tier tests and lints every package, and so does a pull request
    that changes these jobs or the packages' dependencies (`every`). Any other pull request tests
    the changed packages and their dependents, and lints the packages whose own
    files changed, but only if it changes a JS package or a crate published as
    one: a Rust change alone is left to the daily tier. A push tests nothing.
    """
    if tier == "daily" or (tier == "pr" and every):
        return list(known), list(known)
    if tier == "push" or not js_changed:
        return [], []
    return list(changed), [package for package in changed if package in changed_direct]


def build_filter(tested):
    """Return the ultra filter that builds the tested packages and what they use.

    It names directories: ultra cannot group package names that hold a slash.
    """
    directories = {
        json.loads(manifest.read_text())["name"]: manifest.parent.name
        for manifest in ROOT.glob("packages/*/package.json")
    }
    names = "|".join(directories[package] for package in tested)
    return f"+packages/@({names})" if names else ""


def entry(package, command):
    return {"package": package, "command": command}


def test_jobs(tested):
    """Give each package outside GROUPS a job and each group with work one job.

    A group with a single package to test is named after that package.
    """
    grouped = {package for _, members in GROUPS for package in members}
    batches = [(package, [package]) for package in tested if package not in grouped]
    for name, members in GROUPS:
        batch = [package for package in tested if package in members]
        if batch:
            batches.append((name, batch))
    jobs = []
    for name, batch in batches:
        job = {
            "name": batch[0] if len(batch) == 1 else name,
            "packages": [entry(package, TEST_COMMANDS.get(package, "test")) for package in batch],
        }
        # A single-package job loses its group name but keeps its runner requirements.
        if name == NODE_ONLY:
            job["node_only"] = True
        jobs.append(job)
    return jobs


def parse_list(value):
    return json.loads(value) if value else []


def plan(output):
    tested, linted = select(
        os.environ["TIER"],
        os.environ.get("EVERY") == "true",
        os.environ.get("JS_CHANGED") == "true",
        parse_list(os.environ.get("CHANGED")),
        parse_list(os.environ.get("CHANGED_DIRECT")),
        packages_in_filter(),
    )
    jobs = test_jobs(tested)
    compact = {"separators": (",", ":")}
    with open(output, "a", encoding="utf-8") as handle:
        handle.write("packages=" + json.dumps(tested, **compact) + "\n")
        handle.write("build-filter=" + build_filter(tested) + "\n")
        handle.write("lint=" + json.dumps([entry(package, "lint") for package in linted], **compact) + "\n")
        handle.write("test-jobs=" + json.dumps(jobs, **compact) + "\n")
    print("Lint:", ", ".join(linted) or "nothing")
    for job in jobs:
        print(f"Test job {job['name']}:", ", ".join(item["package"] for item in job["packages"]))


def run_parallel(packages, command):
    # Yarn foreach silently skips missing workspaces and scripts.
    scripts = {}
    for directory in json.loads((ROOT / "package.json").read_text())["workspaces"]:
        manifest = json.loads((ROOT / directory / "package.json").read_text())
        scripts[manifest["name"]] = manifest.get("scripts", {})
    argv = ["yarn", "workspaces", "foreach", "--all", "--parallel", "--jobs", "4", "-vv"]
    for package in packages:
        if command not in scripts.get(package, {}):
            raise ValueError(f"Missing workspace script: {package} {command}")
        argv.extend(["--include", package])
    return subprocess.run([*argv, "run", command], stdin=subprocess.DEVNULL).returncode


def run(entries):
    if not entries:
        raise ValueError("No JS packages to run")
    packages = [item["package"] for item in entries]
    commands = {item["command"] for item in entries}
    if len(packages) > 1 and (
        commands == {"lint"} or (commands == {"test"} and set(packages) <= set(dict(GROUPS)[NODE_ONLY]))
    ):
        return run_parallel(packages, entries[0]["command"])
    failed = []
    for item in entries:
        package, command = item["package"], item["command"]
        print(f"::group::{package}: yarn {command}", flush=True)
        code = subprocess.run(["yarn", "workspace", package, command], stdin=subprocess.DEVNULL).returncode
        print("::endgroup::", flush=True)
        if code:
            failed.append(package)
            print(f"::error title=yarn {command} failed::{package} exited with {code}", flush=True)
    if failed:
        print("Failed:", ", ".join(failed))
        return 1
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=["plan", "run"])
    parser.add_argument("--output", default=os.environ.get("GITHUB_OUTPUT"))
    args = parser.parse_args()
    if args.command == "plan":
        if not args.output:
            raise ValueError("Planning needs an output file")
        plan(args.output)
        return 0
    return run(parse_list(os.environ.get("PACKAGES")))


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (ValueError, KeyError, TypeError, OSError) as error:
        print(f"::error::{error}", file=sys.stderr)
        sys.exit(1)
