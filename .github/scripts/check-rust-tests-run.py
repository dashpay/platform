#!/usr/bin/env python3
"""Fail when a workspace crate has tests that no CI job runs.

The Rust test jobs name the crates they test one by one (`--package` or `-p`
in the WORKFLOWS below). A crate left out of every list still compiles under
clippy, so its tests can break without any check going red: a strategy-tests
test failed on v5.2-dev for days that way (#6583). This check lists the
workspace members whose sources hold a test and fails for each one that no
test command in those workflows names.

A test command is a `cargo test`, `cargo nextest run` or `cargo llvm-cov`
call, or a call through the `RUN` array tests-rs-workspace.yml builds from
them. Commands with `--no-run` or `--doc` do not count: one only builds, the
other runs doctests alone.

On failure: add the crate to the nextest `--package` list in
tests-rs-workspace.yml, or give it a test command of its own when it cannot
share that build.
"""
import os
from pathlib import Path
import re
import sys
import tomllib


ROOT = Path(__file__).resolve().parents[2]
WORKFLOWS = (
    ".github/workflows/tests-rs-workspace.yml",
    ".github/workflows/tests-rs-wasm.yml",
)

TEST_ATTRIBUTE = re.compile(
    r"#\[(?:tokio::test|test|wasm_bindgen_test|rstest|test_case)\b|\bproptest!"
)
RUNS_TESTS = re.compile(
    r'\bcargo (?:test|nextest run|llvm-cov (?:test|nextest))\b|^"\$\{RUN\[@\]\}"'
)
BUILDS_ONLY = re.compile(r"(?<![\w-])--(?:no-run|doc)\b")
PACKAGE = re.compile(r"(?<![\w-])(?:--package|-p)(?:\s+|=)([A-Za-z0-9_-]+)")
RUN_KEY = re.compile(r"^(\s*)(?:- )?run:\s*(.*)$")
SKIPPED_DIRECTORIES = {"target", "node_modules", ".git"}


def run_scripts(text):
    """Yield the script of every `run` key in a workflow's text.

    A folded block (`>` or `>-`) is joined into one line, as YAML reads it.
    """
    lines = text.splitlines()
    index = 0
    while index < len(lines):
        match = RUN_KEY.match(lines[index])
        index += 1
        if not match:
            continue
        indent, rest = len(match.group(1)), match.group(2).strip()
        if rest and rest[0] not in "|>":
            yield rest
            continue
        block = []
        while index < len(lines) and (
            not lines[index].strip() or len(lines[index]) - len(lines[index].lstrip()) > indent
        ):
            block.append(lines[index].strip())
            index += 1
        yield (" " if rest.startswith(">") else "\n").join(block)


def test_commands(script):
    """Return the commands of a shell script that run tests.

    Comment lines are dropped and backslash-continued lines joined first.
    """
    commands, current = [], ""
    for line in script.splitlines():
        stripped = line.strip()
        if stripped.startswith("#"):
            continue
        if stripped.endswith("\\"):
            current += stripped[:-1] + " "
            continue
        commands.append(current + stripped)
        current = ""
    if current:
        commands.append(current)
    return [
        command
        for command in commands
        if RUNS_TESTS.search(command) and not BUILDS_ONLY.search(command)
    ]


def tested_packages(texts):
    """Return the packages that the test commands of these workflows name."""
    return {
        package
        for text in texts
        for script in run_scripts(text)
        for command in test_commands(script)
        for package in PACKAGE.findall(command)
    }


def members(root):
    """Return (package name, directory) for every workspace member."""
    manifest = tomllib.loads((root / "Cargo.toml").read_text())
    found = []
    for path in manifest["workspace"]["members"]:
        directory = root / path
        package = tomllib.loads((directory / "Cargo.toml").read_text())["package"]
        found.append((package["name"], directory))
    return found


def has_tests(directory, nested=()):
    """Whether a Rust source under `directory` holds a test.

    Comment lines do not count: a doc example's test runs with the doctests.
    Sources under `nested` directories belong to other members and are left
    out, as are build output and JS dependencies.
    """
    nested = {Path(path).resolve() for path in nested}
    for current, directories, files in os.walk(directory):
        current = Path(current).resolve()
        directories[:] = [
            name
            for name in directories
            if name not in SKIPPED_DIRECTORIES and (current / name).resolve() not in nested
        ]
        for name in files:
            if name.endswith(".rs") and any(
                TEST_ATTRIBUTE.search(line)
                for line in (current / name).read_text(errors="replace").splitlines()
                if not line.lstrip().startswith("//")
            ):
                return True
    return False


def untested(root=ROOT, workflows=WORKFLOWS):
    """Return the names of the members with tests that no workflow runs."""
    tested = tested_packages((root / path).read_text() for path in workflows)
    found = members(root)
    directories = [directory.resolve() for _, directory in found]
    missing = []
    for name, directory in found:
        if name in tested:
            continue
        nested = [
            other
            for other in directories
            if other != directory.resolve() and directory.resolve() in other.parents
        ]
        if has_tests(directory, nested):
            missing.append(name)
    return sorted(missing)


def main():
    missing = untested()
    if missing:
        for name in missing:
            print(
                f"::error title=Rust tests that never run::{name} has tests, but no test "
                f"command in {' or '.join(WORKFLOWS)} names it. Add it to the nextest "
                "--package list in tests-rs-workspace.yml."
            )
        return 1
    print("Every workspace crate with tests is named by a CI test command")
    return 0


if __name__ == "__main__":
    sys.exit(main())
