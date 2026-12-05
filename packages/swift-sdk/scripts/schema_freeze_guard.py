#!/usr/bin/env python3
"""Refuse SwiftData model shape changes while a schema freeze PR is open.

An App Store release is protected by DashReleasedSchemaTests only once its
snapshot is registered on the development branch. Between publication and the
merge of the freeze PR (swift-sdk-freeze-release.yml) nothing compares the live
models with the released store, so a pull request can change the shape under
the released version number and still be green. While a freeze PR is open on a
base, this guard fails every other pull request to that base whose stored shape
(freeze_schema_models.shape_of) differs from its merge base, and tells its
author to merge the freeze PR first. The freeze PR itself is exempt, so that
it can merge.

It reports through a commit status rather than its own exit code, so that a
freeze PR opening or closing can re-evaluate pull requests whose CI already
ran. It reads pull request sources as text and never executes them; run it
from the reviewed base with `python3 -I`.

Usage:
    schema_freeze_guard.py --pr 123 --action synchronize    # a PR event
    schema_freeze_guard.py --all-open --base v5.2-dev        # manual re-run
    schema_freeze_guard.py --base-sha A --head-sha B --assume-freeze   # local

See packages/swift-sdk/SCHEMA_RELEASES.md.
"""

import argparse
import json
import os
import re
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import freeze_schema_models as gen  # noqa: E402

FREEZE_PREFIX = "codex/freeze-swift-schema-v"
STATUS_CONTEXT = "Swift schema freeze guard"
SDK_PREFIX = "packages/swift-sdk/"
# GitHub rejects a longer status description.
DESCRIPTION_LIMIT = 140


class GitHub:
    def __init__(self, repo, token, opener=urllib.request.urlopen, sleep=time.sleep):
        self.repo, self.token, self.opener, self.sleep = repo, token, opener, sleep

    def request(self, method, path, payload=None):
        request = urllib.request.Request(
            f"https://api.github.com/repos/{self.repo}/{path}", method=method,
            data=None if payload is None else json.dumps(payload).encode(),
            headers={"Authorization": f"Bearer {self.token}", "Accept": "application/vnd.github+json",
                     "X-GitHub-Api-Version": "2022-11-28", "Content-Type": "application/json"})
        # Posting the same status twice is harmless, so every method retries.
        for attempt in range(4):
            try:
                with self.opener(request, timeout=45) as response:
                    return json.load(response)
            except urllib.error.HTTPError as error:
                if error.code not in (429, 500, 502, 503, 504) or attempt == 3:
                    raise SystemExit(f"GitHub {method} {path} failed with HTTP {error.code}") from error
            except (urllib.error.URLError, TimeoutError, ConnectionError, ValueError) as error:
                if attempt == 3:
                    raise SystemExit(f"GitHub {method} {path} could not be read") from error
            self.sleep(2 ** attempt)

    def pull_request(self, number):
        return self.request("GET", f"pulls/{number}")

    def open_pull_requests(self, base):
        results, page = [], 1
        while True:
            query = urllib.parse.urlencode({"state": "open", "base": base, "per_page": 100, "page": page})
            rows = self.request("GET", f"pulls?{query}")
            results.extend(rows)
            if len(rows) < 100:
                return results
            page += 1

    def set_status(self, sha, state, description, target_url=None):
        payload = {"state": state, "context": STATUS_CONTEXT, "description": description[:DESCRIPTION_LIMIT]}
        if target_url:
            payload["target_url"] = target_url
        self.request("POST", f"statuses/{sha}", payload)


def is_freeze(pr, repo):
    """A fork can reuse the branch name; only the worker's own branches count."""
    head = pr["head"]
    return ((head.get("repo") or {}).get("full_name") == repo
            # Without regard to case, as the workflow's `startsWith` queues it.
            and head["ref"].lower().startswith(FREEZE_PREFIX))


def scope(pr, action, repo):
    """Which pull requests an event on `pr` asks to evaluate: all, one or none.

    A freeze PR opening, closing or moving to another base (the only `edited`
    the workflow delivers) changes the answer for every open pull request to
    its base, including ones whose CI finished long ago.
    """
    if is_freeze(pr, repo) and action in ("opened", "reopened", "closed", "edited"):
        return "all"
    return "none" if action == "closed" else "one"


def compare(root, base, head):
    """Shape differences between two commits, or raise SystemExit if unreadable."""
    # Without rename detection a moved file lists its old path too, which is
    # the one the inventory at `base` names.
    changed = gen.git(root, "diff", "--name-only", "--no-renames", base, head).split("\n")
    if not any(path.startswith(SDK_PREFIX) for path in changed):
        return []
    inventories = [gen.read_inventory(root, commit) for commit in (base, head)]
    if not (gen.shape_paths(inventories[0]) | gen.shape_paths(inventories[1])) & set(changed):
        return []
    return gen.shape_differences(gen.stored_shape(root, base), gen.stored_shape(root, head))


def verdict(root, pr, freezes, repo, base_commit, head_commit):
    """(state, description, target_url) for one pull request.

    `freezes` are the open freeze PRs targeting the same base.
    """
    if not freezes:
        return "success", "No schema freeze PR is open", None
    if is_freeze(pr, repo):
        return "success", "This is the schema freeze PR", None
    waiting = ", ".join(f"#{freeze['number']}" for freeze in freezes)
    url = freezes[0]["html_url"]
    try:
        merge_base = gen.git(root, "merge-base", base_commit, head_commit).strip()
        differences = compare(root, merge_base, head_commit)
    except (SystemExit, Exception) as error:  # noqa: BLE001
        # Fail closed: an unreadable model graph may hide a shape change. Any
        # error counts (malformed inventory JSON raises ValueError or KeyError,
        # not SystemExit), so one bad head cannot stop the others being judged.
        error = error if str(error) else type(error).__name__
        return "failure", f"Cannot read the stored model shape while {waiting} is open: {error}", url
    if not differences:
        return "success", f"Stored model shape is unchanged ({waiting} is open)", url
    more = f" (+{len(differences) - 1} more)" if len(differences) > 1 else ""
    return ("failure",
            f"Merge schema freeze {waiting} first: this changes the stored model shape. {differences[0]}{more}", url)


def fetch(root, base, numbers):
    """Bring the base branch and the PR heads into the clone, as data."""
    if not re.fullmatch(r"[A-Za-z0-9._/-]+", base) or ".." in base or base.startswith(("-", "/")):
        raise SystemExit("invalid base branch")
    refs = [f"+refs/heads/{base}:refs/remotes/origin/{base}"]
    refs += [f"+refs/pull/{int(number)}/head:refs/schema-freeze-guard/{int(number)}" for number in numbers]
    gen.git(root, "fetch", "--no-tags", "--quiet", "origin", *refs)


def evaluate(root, api, repo, base, pulls, freezes, dry_run=False):
    """Set the status on each of `pulls`; return the number refused."""
    fetch(root, base, [pr["number"] for pr in pulls])
    refused = 0
    for pr in pulls:
        number = pr["number"]
        # The fetched head, not the API's: a push between the two is then
        # judged by its own event instead of being reported under this SHA.
        head = gen.git(root, "rev-parse", f"refs/schema-freeze-guard/{number}").strip()
        state, description, url = verdict(root, pr, freezes, repo, f"refs/remotes/origin/{base}", head)
        refused += state != "success"
        print(f"#{number} {head[:10]} {state}: {description}")
        if not dry_run:
            api.set_status(head, state, description, url)
    return refused


def settle(root, api, repo, base, event, action, everyone, dry_run):
    """Evaluate until the statuses match the freeze PRs open afterwards.

    A freeze PR can open between this run's listing and its status write, and
    that PR's own run may already have refused the same head; a success posted
    after it would stand. So list again after writing, and judge again if the
    set of freeze PRs changed. If it is still changing after three rounds the
    run fails instead of leaving a verdict it could not confirm.
    """
    seen, refused = None, 0
    for attempt in range(4):
        opened = api.open_pull_requests(base)
        freezes = [pr for pr in opened if is_freeze(pr, repo)
                   # The listing can lag the event that closed it.
                   and not (event and action == "closed" and pr["number"] == event["number"])]
        numbers = sorted(pr["number"] for pr in freezes)
        if numbers == seen:
            break
        if attempt == 3:
            raise SystemExit(f"the freeze PRs targeting {base} kept changing; run this workflow again")
        seen = numbers
        refused = evaluate(root, api, repo, base, opened if everyone else [event], freezes, dry_run)
        if dry_run:
            break
    return refused


def run(root, api, repo, *, number=None, action=None, base=None, previous_base=None, dry_run=False):
    if number is not None:
        event = api.pull_request(number)
        base = event["base"]["ref"]
        which = scope(event, action, repo)
        if which == "none":
            print(f"#{number} {action}: nothing to evaluate")
            return 0
        if which == "one" and event["state"] != "open":
            print(f"#{number} is {event['state']}: nothing to evaluate")
            return 0
    else:
        event, which = None, "all"
    refused = settle(root, api, repo, base, event, action, which == "all", dry_run)
    # A freeze PR that left a base no longer guards the pull requests there.
    if which == "all" and previous_base and previous_base != base:
        refused += settle(root, api, repo, previous_base, event, action, True, dry_run)
    return refused


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--repo", help="checkout to read; defaults to the current directory")
    parser.add_argument("--pr", type=int, help="pull request the event is about")
    parser.add_argument("--action", default="synchronize", help="pull_request event action for --pr")
    parser.add_argument("--previous-base", help="the base --pr had before an `edited` event moved it")
    parser.add_argument("--all-open", action="store_true", help="evaluate every open pull request to --base")
    parser.add_argument("--base", help="base branch for --all-open")
    parser.add_argument("--dry-run", action="store_true", help="print verdicts without setting statuses")
    parser.add_argument("--base-sha", help="local comparison: the base commit")
    parser.add_argument("--head-sha", help="local comparison: the head commit")
    parser.add_argument("--assume-freeze", action="store_true",
                        help="local comparison: act as if a freeze PR were open")
    args = parser.parse_args()
    root = gen.repo_root(args.repo)
    if args.base_sha or args.head_sha:
        if not (args.base_sha and args.head_sha) or args.pr or args.all_open:
            parser.error("--base-sha and --head-sha go together, without --pr or --all-open")
        freezes = [{"number": 0, "html_url": ""}] if args.assume_freeze else []
        pr = {"head": {"ref": "", "repo": None}}
        state, description, _ = verdict(root, pr, freezes, "", args.base_sha, args.head_sha)
        print(f"{state}: {description}")
        sys.exit(state != "success")
    if bool(args.pr) == args.all_open or (args.all_open and not args.base):
        parser.error("pass either --pr or --all-open with --base")
    repo = os.environ.get("GITHUB_REPOSITORY", "")
    token = os.environ.get("GITHUB_TOKEN", "")
    if not repo or not token:
        raise SystemExit("GITHUB_REPOSITORY and GITHUB_TOKEN are required")
    refused = run(root, GitHub(repo, token), repo, number=args.pr, action=args.action,
                  base=args.base, previous_base=args.previous_base, dry_run=args.dry_run)
    print(f"{refused} pull request(s) refused")


if __name__ == "__main__":
    main()
