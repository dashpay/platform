#!/usr/bin/env python3
"""Run the unittest tests of a directory a few at a time, in several processes at once.

The release script tests spend their time in the gpg, node and package tools
they start. One file has two thirds of it, so the tests are split and not the
files. A process sets up the classes of its own tests, so the tests of a class
may share only what its setUpClass makes. Each batch's output is printed whole
when it finishes, and the run fails unless every test found was run. A test that
measures time runs with `--alone`, before the others.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
import os
import re
import subprocess
import sys
import time
import unittest


def processors():
    """Return the processors this job may use, which a container limits by quota."""
    count = len(os.sched_getaffinity(0)) if hasattr(os, "sched_getaffinity") else os.cpu_count() or 1
    try:
        with open("/sys/fs/cgroup/cpu.max", encoding="ascii") as handle:
            quota, period = handle.read().split()
        return count if quota == "max" else min(count, max(1, round(int(quota) / int(period))))
    except (OSError, ValueError):
        return count


def names(suite):
    for item in suite:
        if isinstance(item, unittest.TestSuite):
            yield from names(item)
        else:
            yield item.id()


def batches(tests, size):
    """Split the tests into lists of at most `size`, each from one file."""
    files = {}
    for test in tests:
        files.setdefault(test.partition(".")[0], []).append(test)
    split = [found[start:start + size] for found in files.values() for start in range(0, len(found), size)]
    # The files with the most batches first, so that the end is not spent on one.
    return sorted(split, key=lambda batch: -len(files[batch[0].partition(".")[0]]))


def run(batch, directory, timeout=None):
    started = time.monotonic()
    path = os.pathsep.join(filter(None, [os.path.abspath(directory), os.environ.get("PYTHONPATH")]))
    try:
        result = subprocess.run(
            [sys.executable, "-m", "unittest", "-v", *batch], env={**os.environ, "PYTHONPATH": path},
            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace",
            timeout=timeout,
        )
    except subprocess.TimeoutExpired as error:
        output = error.stdout or ""
        if isinstance(output, bytes):
            output = output.decode(errors="replace")
        return batch, 1, 0, f"{output}\nStopped after {timeout:g} seconds", time.monotonic() - started
    except OSError as error:
        # Reported like a failed batch, so that the output of the others still prints.
        return batch, 1, 0, f"Could not start the tests: {error}", time.monotonic() - started
    count = re.findall(r"^Ran (\d+) tests? in", result.stdout, re.MULTILINE)
    return batch, result.returncode, int(count[-1]) if count else 0, result.stdout, time.monotonic() - started


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("directory")
    parser.add_argument("--jobs", type=int, default=min(processors() + 1, 16))
    parser.add_argument("--batch-size", type=int, default=3)
    parser.add_argument("--timeout", type=float, default=600, help="seconds a batch may take; keep it below the limit of the job")
    parser.add_argument("--alone", action="append", default=[], metavar="TEST", help="full name of a test to run with nothing beside it")
    args = parser.parse_args()
    loader = unittest.TestLoader()
    tests = list(names(loader.discover(args.directory)))
    if loader.errors or not tests:
        print("\n".join(loader.errors) or "No tests found")
        print(f"::error::Could not load the tests of {args.directory}")
        return 1
    unknown = set(args.alone) - set(tests)
    if unknown:
        print(f"::error::No such test: {', '.join(sorted(unknown))}")
        return 1
    failed, total = [], 0

    def report(batch, code, count, output, seconds):
        nonlocal total
        total += count
        label = f"{batch[0]}{f' and {len(batch) - 1} more' if len(batch) > 1 else ''}"
        bad = code != 0 or count != len(batch)
        print(f"::group::{'failed' if bad else 'passed'} in {seconds:.0f}s: {label}\n{output}\n::endgroup::", flush=True)
        if bad:
            failed.append(label)

    for test in args.alone:
        report(*run([test], args.directory, args.timeout))
    rest = [test for test in tests if test not in args.alone]
    print(f"Running {len(rest)} tests in {args.jobs} processes", flush=True)
    with ThreadPoolExecutor(args.jobs) as pool:
        for done in as_completed([pool.submit(run, batch, args.directory, args.timeout) for batch in batches(rest, args.batch_size)]):
            report(*done.result())
    for label in failed:
        print(f"::error::Failed: {label}")
    print(f"Ran {total} of {len(tests)} tests")
    return 1 if failed or total != len(tests) else 0


if __name__ == "__main__":
    sys.exit(main())
