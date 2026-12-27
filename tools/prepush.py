#!/usr/bin/env python3
"""Pre-push verification for the generated-bindings world.

Runs the same gates CI does: core tests, bindings freshness/determinism,
bridge coverage, and the local smoke tests. Fast-fails on the first error.
"""

import os
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

CHECKS: list[tuple[str, list[str]]] = [
    ("cargo test", ["cargo", "test"]),
    (
        "Python processing contract",
        ["python3", "bindings/python/tests/test_processing.py"],
    ),
    ("bridge builds", ["cargo", "build", "--lib", "--features", "bridge"]),
    # Every prior gate here built the union of features. `mc_tick.rs` once
    # reached into the meshing bridge module for its base64 helper, which
    # only broke on `bridge,mc-tick` without `meshing` — a combination no
    # other check exercises. Build it directly so that class of breakage
    # fails here instead of surviving to a downstream feature-set nobody
    # tries at review time.
    ("bridge+mc-tick builds", ["cargo", "build", "--lib", "--features", "bridge,mc-tick"]),
    # Same shape, in the CLI: `render` didn't imply `mesh`, so `animate.rs`
    # (gated on `any(mesh, render)`, and using `nucleation::tick_timeline`)
    # broke under a `render`-only build while `mesh`-only stayed green.
    ("cli render builds", ["cargo", "check", "-p", "nucleation-cli", "--features", "render"]),
    ("bindings fresh", ["bash", "-c", "./tools/gen-bindings.sh && git diff --exit-code -- bindings"]),
    ("bridge coverage", ["python3", "tools/check_bridge_coverage.py"]),
    # The sdist is staged from a *copy* of the tree, so it can be broken by
    # something the in-tree build never notices. v0.9.0 shipped exactly that:
    # `[workspace] members = ["crates/*"]` resolved fine here and died in CI with
    # "failed to read crates/*/Cargo.toml", because the staging script did not
    # copy the members. Resolving the staged manifest is a couple of seconds and
    # catches that whole class; actually building it is CI's job.
    (
        "sdist manifest resolves",
        [
            "bash",
            "-c",
            "python3 tools/stage-python-sdist.py >/dev/null "
            "&& cargo metadata --manifest-path bindings/python/rust/Cargo.toml "
            "--no-deps --format-version 1 >/dev/null",
        ],
    ),
    ("smoke: C", ["./crates/nucleation/examples/bridge_smoke/c/run.sh"]),
    ("smoke: C++", ["./crates/nucleation/examples/bridge_smoke/cpp/run.sh"]),
    ("smoke: PHP", ["./crates/nucleation/examples/bridge_smoke/php/run.sh"]),
    ("quickstarts: C++, PHP, Kotlin", ["./tools/check-quickstarts.sh"]),
    ("smoke: JS", ["./crates/nucleation/examples/bridge_smoke/js/run.sh"]),
    ("smoke: Python", ["./crates/nucleation/examples/bridge_smoke/python/run.sh"]),
]


# Rust build/test checks already run earlier in `tools/dev.sh full`.
# When invoked from `tier_full` with `PREPUSH_SKIP_RUST_CHECKS=1`, skip these
# four to avoid running them twice while keeping standalone `prepush.py`
# behavior 100% unchanged.
RUST_CHECKS_IN_FULL = {
    "cargo test",
    "bridge builds",
    "bridge+mc-tick builds",
    "cli render builds",
}


def main() -> int:
    skip_rust = os.environ.get("PREPUSH_SKIP_RUST_CHECKS") == "1"
    for name, cmd in CHECKS:
        if skip_rust and name in RUST_CHECKS_IN_FULL:
            print(f"==> {name} (skipped: PREPUSH_SKIP_RUST_CHECKS=1)")
            continue
        print(f"==> {name}")
        proc = subprocess.run(cmd, cwd=ROOT)
        if proc.returncode != 0:
            print(f"FAILED: {name}", file=sys.stderr)
            return proc.returncode
    print("all pre-push checks passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
