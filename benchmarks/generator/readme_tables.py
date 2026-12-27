#!/usr/bin/env python3
"""Rewrite the corpus tables of benchmarks/schematics/README.md.

    cargo build --release -p nucleation --features schem-bench --bin schem-bench
    python3 benchmarks/generator/readme_tables.py target/release/schem-bench

Runs every embedded test, then measures every circuit, so use an idle machine.
`--bench FILE` takes saved output of `schem-bench bench --json` instead.
"""

import argparse
import json
import subprocess
from pathlib import Path

CORPUS = Path(__file__).resolve().parents[1] / "schematics"
BEGIN, END = "<!-- corpus:begin -->\n", "<!-- corpus:end -->\n"
CATEGORIES = ["combinational", "sequential", "analog", "mechanical", "stress"]


def documents(text):
    """The JSON values in `text`, one after the other."""
    decoder, at = json.JSONDecoder(), 0
    while at < len(text.rstrip()):
        value, at = decoder.raw_decode(text, at)
        yield value
        at += len(text[at:]) - len(text[at:].lstrip())


def width(port):
    """Bits of a port, or 1 for a bool."""
    kind = port["io_type"]
    return next(iter(kind.values()))["bits"] if isinstance(kind, dict) else 1


def ports(side):
    named = [f"`{n}`" + (f":{width(p)}" if width(p) > 1 else "") for n, p in sorted(side.items())]
    return " ".join(named)


def human(n):
    """Three significant digits."""
    for limit, unit in [(1e6, "M"), (1e3, "k")]:
        if n >= limit:
            n /= limit
            return f"{n:.{max(0, 2 - (n >= 10) - (n >= 100))}f}{unit}"
    return f"{n:.0f}"


def row(circuit, tests, bench):
    name, suite = circuit["cell"]["name"], circuit["suite"]
    steps = sum(len(t["steps"]) for t in tests)
    stimulus = suite["bench"].get("stimulus")
    load = [t for t in tests if t["name"] == stimulus]
    settle = max((s["settle_ticks"] for t in load for s in t["steps"]), default="–")
    speed = ["–"] * 3
    if bench:
        calls = bench["calls_per_sec"]
        speed = [
            human(bench["ticks_per_sec"]["median"]),
            f"{bench['iqr'] * 100:.1f}%",
            human(calls["median"]) if calls else "–",
        ]
    about = suite["doc"]["about"].replace("|", "\\|")
    cells = [
        f"[{name}]({circuit['file'].parent.name}/{name}.schem)",
        about,
        f"{ports(circuit['io']['inputs'])} → {ports(circuit['io']['outputs'])}",
        f"{len(tests)} / {steps}",
        settle,
        *speed,
    ]
    return f"| {' | '.join(map(str, cells))} |"


def main():
    args = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    args.add_argument("schem_bench")
    args.add_argument("--bench", type=Path)
    args = args.parse_args()

    def run(command):
        paths = [str(CORPUS / c) for c in CATEGORIES]
        # `bench` fails when a circuit cannot be measured, but reports the rest.
        out = subprocess.run(
            [args.schem_bench, command, *paths, "--json"],
            check=command != "bench",
            stdout=subprocess.PIPE,
        )
        return out.stdout.decode()

    def by_file(rows):
        return {Path(r["file"]).stem: r["report"] for r in rows}

    circuits = list(documents(run("inspect")))
    for circuit in circuits:
        circuit["file"] = Path(circuit["file"])
    tests = by_file(json.loads(run("test")))
    bench = by_file(json.loads(args.bench.read_text() if args.bench else run("bench")))

    all_tests = [t for report in tests.values() for t in report["tests"]]
    steps = sum(len(t["steps"]) for t in all_tests)
    text = f"{len(circuits)} circuits, {len(all_tests)} tests, {steps:,} checked steps.\n"
    for category in CATEGORIES:
        text += (
            f"\n### {category.capitalize()}\n\n"
            "| circuit | what it does | ports | tests / steps | settle | ticks/s | IQR | calls/s |\n"
            "|---|---|---|--:|--:|--:|--:|--:|\n"
        )
        for circuit in sorted(circuits, key=lambda c: c["file"].stem):
            if circuit["file"].parent.name == category:
                name = circuit["file"].stem
                text += row(circuit, tests[name]["tests"], bench.get(name)) + "\n"

    readme = CORPUS / "README.md"
    before, rest = readme.read_text().split(BEGIN)
    readme.write_text(before + BEGIN + text + END + rest.split(END)[1])


if __name__ == "__main__":
    main()
