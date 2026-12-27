#!/usr/bin/env python3
"""Run the test suite in parallel processes: one per test class, or one per test
in classes that set `split = True` because each of their tests is slow."""

import os
import subprocess
import sys
import time
import unittest
from concurrent.futures import ThreadPoolExecutor, as_completed

HERE = os.path.dirname(os.path.abspath(__file__))


def jobs(suite):
    for item in suite:
        if isinstance(item, unittest.TestSuite):
            yield from jobs(item)
        elif getattr(item, "split", False):
            yield item.id()
        else:
            yield f"{type(item).__module__}.{type(item).__qualname__}"


def run(name):
    start = time.monotonic()
    r = subprocess.run([sys.executable, "-m", "unittest", name], cwd=HERE, capture_output=True, text=True)
    return name, r, time.monotonic() - start


def main():
    sys.path.insert(0, HERE)
    names = sorted(set(jobs(unittest.defaultTestLoader.discover(os.path.join(HERE, "tests"), top_level_dir=HERE))))
    failed = False
    with ThreadPoolExecutor(max(2, (os.cpu_count() or 4) * 2 // 3)) as pool:
        for job in as_completed([pool.submit(run, name) for name in names]):
            name, r, seconds = job.result()
            summary = r.stderr.strip().splitlines()[-1] if r.stderr.strip() else "no output"
            print(f"{name}: {summary} ({seconds:.1f}s)", flush=True)
            if r.returncode:
                failed = True
                print(r.stdout + r.stderr, flush=True)
    sys.exit(failed)


if __name__ == "__main__":
    main()
