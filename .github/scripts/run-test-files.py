#!/usr/bin/env python3
"""Run every unittest file of a directory in a process of its own, several at once.

The release script tests spend their time waiting for gpg, node and package
tools they start, so one after another they leave the runner idle. Each file's
output is printed whole when it finishes.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
import os
from pathlib import Path
import subprocess
import sys
import time


def run(path):
    started = time.monotonic()
    result = subprocess.run(
        [sys.executable, "-m", "unittest", "discover", "-v", "-s", str(path.parent), "-p", path.name],
        stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace",
    )
    return path.name, result.returncode, result.stdout, time.monotonic() - started


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--jobs", type=int, default=max(os.cpu_count() or 1, 4))
    args = parser.parse_args()
    # The largest files are about the slowest, so they start first.
    files = sorted(args.directory.glob("test*.py"), key=lambda path: -path.stat().st_size)
    if not files:
        print(f"::error::No test files in {args.directory}")
        return 1
    failed = []
    with ThreadPoolExecutor(args.jobs) as pool:
        for done in as_completed([pool.submit(run, path) for path in files]):
            name, code, output, seconds = done.result()
            print(f"::group::{name}: {'failed' if code else 'passed'} in {seconds:.0f}s\n{output}\n::endgroup::", flush=True)
            if code:
                failed.append(name)
    if failed:
        print(f"::error::Failed: {', '.join(sorted(failed))}")
        return 1
    print(f"{len(files)} test files passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
