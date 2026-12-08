#!/usr/bin/env python3
"""Fail when a workspace crate has tests that CI does not run, or not on its changes.

The Rust test jobs name the crates they test one by one (`--package` or `-p`
in the WORKFLOWS below). A crate left out of every list still compiles under
clippy, so its tests can break without any check going red: a strategy-tests
test failed on v5.2-dev for days that way (#6583). This check lists the
workspace members whose sources hold a test and fails for each one that no
test command in those workflows names.

Naming the crate is not enough: tests.yml starts the Rust jobs only when a
changed file matches a pattern in FILTER. So the check also fails for a
tested crate's source file or manifest that no pattern matches, and for a
file outside the crate that its sources embed (`include_str!`,
`include_bytes!`, such as the Kotlin declarations the JNI tests compare) that
no pattern matches.

A test command is a `cargo test`, `cargo nextest run` or `cargo llvm-cov`
call, or a call through the `RUN` array tests-rs-workspace.yml builds from
them. Commands with `--no-run` or `--doc` do not count: one only builds, the
other runs doctests alone.

On failure: add the crate to the nextest `--package` list in
tests-rs-workspace.yml (or give it a test command of its own when it cannot
share that build), and add the reported paths to the crate's entry in FILTER.
"""
import fnmatch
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
FILTER = ".github/package-filters/rs-packages-no-workflows.yml"

TEST_NAME = r"(?:\w+::)*(?:test|wasm_bindgen_test|rstest|test_case)"
TEST_ATTRIBUTE = re.compile(
    # `#[test]`, `#[tokio::test(...)]`, `#[wasm_bindgen_test::wasm_bindgen_test]`
    rf"#\[{TEST_NAME}\b"
    # `#[cfg_attr(not(target_arch = "wasm32"), test)]`, but not
    # `#[cfg_attr(test, derive(...))]`, whose `test` is the condition
    rf"|#\[cfg_attr\(.*,\s*{TEST_NAME}\s*(?:\(|\)\s*\])"
    r"|\bproptest!"
)
INCLUDE = re.compile(
    r'include_(?:str|bytes)!\s*\(\s*'
    r'(concat!\s*\(\s*env!\s*\(\s*"CARGO_MANIFEST_DIR"\s*\)\s*,\s*)?"([^"]+)"'
)
RUNS_TESTS = re.compile(
    r'\bcargo (?:test|nextest run|llvm-cov (?:test|nextest))\b|^"\$\{RUN\[@\]\}"'
)
BUILDS_ONLY = re.compile(r"(?<![\w-])--(?:no-run|doc)\b")
PACKAGE = re.compile(r"(?<![\w-])(?:--package|-p)(?:\s+|=)([A-Za-z0-9_-]+)")
RUN_KEY = re.compile(r"^(\s*)(?:- )?run:\s*(.*)$")
SHELL_COMMENT = re.compile(r"(?:^|\s)#.*$")
FILTER_PATTERN = re.compile(r"^\s*-\s+([^*\s#][^\s#]*)\s*$", re.M)
SKIPPED_DIRECTORIES = {"target", "node_modules", ".git"}
# A change to these alone needs no test run: clippy builds them.
UNTESTED_DIRECTORIES = {"benches", "examples"}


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

    Comments are dropped and backslash-continued lines joined first.
    """
    commands, current = [], ""
    for line in script.splitlines():
        stripped = SHELL_COMMENT.sub("", line).strip()
        if not stripped:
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


def rust_code(path):
    """Return a Rust file's text with its comments removed.

    A doc example's test runs with the doctests, and a test attribute or an
    `include_str!` written in a comment is no test and embeds nothing.
    """
    text = re.sub(r"/\*.*?\*/", " ", path.read_text(errors="replace"), flags=re.S)
    return "\n".join(line.split("//", 1)[0] for line in text.splitlines())


def sources(directory, nested=()):
    """Yield the Rust sources of a crate.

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
            if name.endswith(".rs"):
                yield current / name


def has_tests(directory, nested=()):
    """Whether a Rust source of a crate holds a test."""
    return any(TEST_ATTRIBUTE.search(rust_code(path)) for path in sources(directory, nested))


def embedded_files(directory, nested=()):
    """Return the files outside a crate that its sources embed.

    A path built by `concat!` is known up to its first literal; one ending in
    `/` stands for the files of that directory.
    """
    directory = Path(directory).resolve()
    found = set()
    for path in sources(directory, nested):
        for manifest_relative, literal in INCLUDE.findall(rust_code(path)):
            base = directory if manifest_relative else path.parent
            target = Path(os.path.normpath(base / literal.lstrip("/" if manifest_relative else "")))
            if directory not in target.parents:
                found.add(str(target) + ("/" if literal.endswith("/") else ""))
    return sorted(found)


def filter_patterns(text):
    """Return the path patterns of a paths-filter file, anchors left out."""
    return FILTER_PATTERN.findall(text)


def covered(path, patterns):
    """Whether a changed file at `path` (a directory if it ends in `/`) matches a pattern."""
    probe = path + "file" if path.endswith("/") else path
    return any(fnmatch.fnmatchcase(probe, pattern) for pattern in patterns)


def check(root=ROOT, workflows=WORKFLOWS, filter_file=FILTER):
    """Return (untested crates, {crate: paths whose change starts no Rust job})."""
    root = Path(root).resolve()
    tested = tested_packages((root / path).read_text() for path in workflows)
    patterns = filter_patterns((root / filter_file).read_text())
    found = members(root)
    directories = [directory.resolve() for _, directory in found]
    missing, untriggered = [], {}
    for name, directory in found:
        directory = directory.resolve()
        nested = [other for other in directories if other != directory and directory in other.parents]
        if not has_tests(directory, nested):
            continue
        if name not in tested:
            missing.append(name)
        paths = [directory / "Cargo.toml"] + [
            path
            for path in sources(directory, nested)
            if not UNTESTED_DIRECTORIES & set(path.relative_to(directory).parts)
        ]
        relative = [str(path.relative_to(root)) for path in paths]
        relative += [
            str(Path(path).relative_to(root)) + ("/" if path.endswith("/") else "")
            for path in embedded_files(directory, nested)
        ]
        uncovered = sorted(path for path in relative if not covered(path, patterns))
        if uncovered:
            untriggered[name] = uncovered
    return sorted(missing), untriggered


def main():
    missing, untriggered = check()
    for name in missing:
        print(
            f"::error title=Rust tests that never run::{name} has tests, but no test "
            f"command in {' or '.join(WORKFLOWS)} names it. Add it to the nextest "
            "--package list in tests-rs-workspace.yml."
        )
    for name, paths in untriggered.items():
        shown = ", ".join(paths[:5]) + (f" and {len(paths) - 5} more" if len(paths) > 5 else "")
        print(
            f"::error title=Rust tests that a change does not start::A change to {shown} "
            f"starts no Rust job, though {name}'s tests build from it. Add the paths to "
            f"{name}'s entry in {FILTER}."
        )
    if missing or untriggered:
        return 1
    print("Every workspace crate with tests is named by a CI test command and its files start the Rust jobs")
    return 0


if __name__ == "__main__":
    sys.exit(main())
