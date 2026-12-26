#!/usr/bin/env python3
"""Run the unittest tests of a directory a few at a time, in several processes at once.

The release script tests spend their time in the gpg, node and package tools
they start. One file has two thirds of it, so the tests are split and not the
files. A process sets up the classes of its own tests, so the tests of a class
may share only what its setUpClass makes. Each batch's output is printed whole
when it finishes, and the run fails unless every test found was run.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
import os
import re
import subprocess
import sys
import time
import unittest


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


def run(batch, directory):
    started = time.monotonic()
    path = os.pathsep.join(filter(None, [os.path.abspath(directory), os.environ.get("PYTHONPATH")]))
    result = subprocess.run(
        [sys.executable, "-m", "unittest", "-v", *batch], env={**os.environ, "PYTHONPATH": path},
        stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace",
    )
    count = re.findall(r"^Ran (\d+) tests? in", result.stdout, re.MULTILINE)
    return batch, result.returncode, int(count[-1]) if count else 0, result.stdout, time.monotonic() - started


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("directory")
    parser.add_argument("--jobs", type=int, default=max(os.cpu_count() or 1, 4))
    parser.add_argument("--batch-size", type=int, default=3)
    args = parser.parse_args()
    loader = unittest.TestLoader()
    tests = list(names(loader.discover(args.directory)))
    if loader.errors or not tests:
        print("\n".join(loader.errors) or "No tests found")
        print(f"::error::Could not load the tests of {args.directory}")
        return 1
    failed, total = [], 0
    with ThreadPoolExecutor(args.jobs) as pool:
        for done in as_completed([pool.submit(run, batch, args.directory) for batch in batches(tests, args.batch_size)]):
            batch, code, count, output, seconds = done.result()
            total += count
            label = f"{batch[0]}{f' and {len(batch) - 1} more' if len(batch) > 1 else ''}"
            print(f"::group::{'failed' if code else 'passed'} in {seconds:.0f}s: {label}\n{output}\n::endgroup::", flush=True)
            if code or count != len(batch):
                failed.append(label)
    for label in failed:
        print(f"::error::Failed: {label}")
    print(f"Ran {total} of {len(tests)} tests")
    return 1 if failed or total != len(tests) else 0


if __name__ == "__main__":
    sys.exit(main())
