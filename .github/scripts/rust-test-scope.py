#!/usr/bin/env python3
"""Pick the Rust tests a pull request can affect.

A crate's tests can change their result only if the crate itself, a crate it
depends on, or a file one of its sources names in another package changed. This
script works out that set from `cargo metadata` and the changed files, and
prints it as step outputs for tests-rs-workspace.yml:

- `full`: true when the change could affect anything, so nothing is skipped.
- `crates`: the affected workspace crates, as `|name|name|` for `contains()`.
- `filter`: the same set as a nextest filterset, `all()` for a full run.
- `shielded-crates`: the packages to run in the shielded phase, or empty.

It fails safe: a changed manifest, and a file it cannot place (Cargo.lock, the
toolchain, a workflow, a new top-level directory), make the run a full one. The nightly run
is always full.
"""
import argparse
import collections
import json
import os
from pathlib import Path
import re
import subprocess
import sys

# Files no Rust test reads unless a crate's source names them, which `scope`
# looks for first.
INERT = re.compile(
    r"""
    (?: book | docs | \.claude | \.agents | \.codex | \.yarn | \.vscode ) /
    | packages/ (?: swift-sdk | kotlin-sdk | react-native-sdk | dashmate | bench-suite
                  | dash-spv | wallet-lib | js-[^/]+ ) /
    | \.github/ (?! workflows/tests(-rs-workspace)?\.yml $ | actions/rust/ | runner-requirements
                    | scripts/(?:(?:runner-image|rust-test-scope)\.py|run-tests-of\.sh) $ )
    | [^/]+\.md $
    | qa-contract/plans/[^/]+\.md \Z
    | \.gitleaks\.toml \Z
    | (?: package\.json | yarn\.lock | \.pnp\.[a-z.]+ | \.yarnrc\.yml ) $
    """,
    re.VERBOSE,
)
# `../rs-drive/tests/x.json` or `../../../packages/kotlin-sdk/y`, in a string literal.
REFERENCE = re.compile(r"(?:\.\./)+((?:packages/)?[A-Za-z0-9_-]+/?[A-Za-z0-9_./-]*)")


# The crates whose shielded tests run in a phase of their own.
SHIELDED_CRATES = {"dpp", "drive", "drive-abci", "dash-sdk", "drive-proof-verifier"}
SHIELDED = re.compile(r"shield|orchard|halo2", re.IGNORECASE)


def reachable(start, neighbours):
    found, queue = set(start), list(start)
    while queue:
        new = neighbours[queue.pop()] - found
        found |= new
        queue.extend(new)
    return found


class Workspace:
    def __init__(self, metadata):
        root = metadata["workspace_root"].rstrip("/") + "/"
        self.root = Path(root)
        self.directories = {}
        for package in metadata["packages"]:
            directory = package["manifest_path"].removeprefix(root).rpartition("/")[0]
            self.directories[directory] = package["name"]
        names = set(self.directories.values())
        self.dependencies = collections.defaultdict(set)
        self.built_on = collections.defaultdict(set)  # dependents, but for dev-dependencies
        for package in metadata["packages"]:
            for dependency in package["dependencies"]:
                if dependency["name"] in names and dependency.get("path"):
                    self.dependencies[package["name"]].add(dependency["name"])
                    if dependency["kind"] != "dev":
                        self.built_on[dependency["name"]].add(package["name"])

    def crate_of(self, path):
        """Return the crate whose directory holds the file, or None."""
        parts = path.split("/")
        for length in range(len(parts) - 1, 0, -1):
            name = self.directories.get("/".join(parts[:length]))
            if name:
                return name
        return None

    def affected(self, crates):
        """Return the crates and everything whose tests are built with them.

        Only a crate's own tests see its dev-dependencies, so a crate reached
        through one is affected, but the crates that depend on it are not.
        """
        built = reachable(crates, self.built_on)
        return built | {name for name, needed in self.dependencies.items() if needed & built}

    def directories_of_dependencies(self, crates):
        """Return the directories of the crates and of all they are built or tested with."""
        found = reachable(crates, self.dependencies)
        return [f"{directory}/" for directory, name in self.directories.items() if name in found]

    def references(self):
        """Return {crate: paths in other packages that its Rust sources name}."""
        packages = {path.name for path in (self.root / "packages").iterdir() if path.is_dir()}
        found = collections.defaultdict(set)
        for directory, crate in self.directories.items():
            for source in (self.root / directory).rglob("*.rs"):
                for match in REFERENCE.findall(source.read_text(encoding="utf-8", errors="replace")):
                    target = match.removeprefix("packages/")
                    package = target.partition("/")[0]
                    if package in packages and f"packages/{package}" != directory:
                        found[crate].add(f"packages/{target}")
        return found


def scope(workspace, changed):
    """Return the affected crates, or None and the file that needs a full run."""
    if not changed:
        return None, "no changed files"
    references = workspace.references()
    rebuilt, readers = set(), set()
    for path in changed:
        # A feature that one crate turns on is on in every crate of the build.
        if path.endswith("Cargo.toml"):
            return None, path
        owner = workspace.crate_of(path)
        reading = {crate for crate, paths in references.items() if path.startswith(tuple(paths))}
        if owner:
            rebuilt.add(owner)
        elif not reading and not INERT.match(path):
            return None, path
        readers |= reading
        # A named fixture is read by the reader's own tests. Any other named file
        # may be compiled into the reader, so what is built on it changes too.
        if "/tests/" not in path:
            rebuilt |= reading
    return workspace.affected(rebuilt) | readers, None


def mentions_shielded(workspace, base, changed):
    """Whether a change to what the shielded phase builds is about shielded code.

    A heuristic, for pull requests only: the phase takes about 17 minutes, and
    its tests also cover shared code that a change could break without naming
    anything shielded. The run after the merge goes by the affected crates alone.
    """
    built = workspace.directories_of_dependencies(SHIELDED_CRATES)
    if any(SHIELDED.search(path) for path in changed if path.startswith(tuple(built))):
        return True
    diff = subprocess.check_output(
        ["git", "diff", "--no-renames", "--unified=0", base, "HEAD", "--"]
        + [f":(glob){directory}**/*.{suffix}" for directory in built for suffix in ("rs", "proto")],
        text=True,
        errors="replace",
    )
    return any(
        SHIELDED.search(line)
        for line in diff.splitlines()
        if line.startswith(("+", "-")) and not line.startswith(("+++", "---"))
    )


def changed_files(base):
    # --no-renames: a file moved out of a crate still counts as a change to it.
    output = subprocess.check_output(["git", "diff", "--no-renames", "--name-only", "-z", base, "HEAD"], text=True)
    return [path for path in output.split("\0") if path]


def outputs(crates):
    if crates is None:
        return {"full": "true", "crates": "", "filter": "all()"}
    ordered = sorted(crates)
    return {
        "full": "false",
        "crates": "|" + "|".join(ordered) + "|",
        "filter": " + ".join(f"package(={name})" for name in ordered) or "none()",
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--base", help="commit to compare HEAD with; a full run without it")
    parser.add_argument("--shielded-if-mentioned", action="store_true",
                        help="skip the shielded phase unless the change is about shielded code")
    parser.add_argument("--output", default=os.environ.get("GITHUB_OUTPUT"))
    args = parser.parse_args()

    crates, reason = None, "no commit to compare with"
    shielded = SHIELDED_CRATES
    if args.base:
        metadata = json.loads(
            subprocess.check_output(["cargo", "metadata", "--format-version", "1", "--no-deps", "--locked"])
        )
        workspace, changed = Workspace(metadata), changed_files(args.base)
        crates, reason = scope(workspace, changed)
        if crates is not None:
            shielded = crates & SHIELDED_CRATES
            if shielded and args.shielded_if_mentioned and not mentions_shielded(workspace, args.base, changed):
                shielded = set()
    values = {**outputs(crates), "shielded-crates": " ".join(sorted(shielded))}
    if args.output:
        with open(args.output, "a", encoding="utf-8") as handle:
            handle.writelines(f"{key}={value}\n" for key, value in values.items())
    print(f"Testing every crate: {reason}" if crates is None else f"Testing {len(crates)} crates: {sorted(crates)}")
    print(f"Shielded test packages: {values['shielded-crates'] or 'none'}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
