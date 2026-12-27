#!/usr/bin/env python3
"""Rebuild everything derived from the programs: roms/, golden/, gallery/ and the
tables of ../DATALOOP_TEST_PLAN.md.

    python3 build.py           # rewrite the files
    python3 build.py --check   # fail if any committed file is out of date
"""

import argparse
import json
import os
import re
import sys
import tempfile
from concurrent.futures import ProcessPoolExecutor

from rvkit import golden, image, rom, suite

HERE = os.path.dirname(os.path.abspath(__file__))
PLAN = os.path.join(HERE, "..", "DATALOOP_TEST_PLAN.md")
# What an instruction and a step of the graphics unit take in the current hardware, in game ticks:
# ../ARCHITECTURE.md, section 7, and two phases of 6,000 from ../components/gpu/DESIGN.md.
INSTRUCTION_GT, STEP_GT = 2834, 12000
ABI = "zero ra sp gp tp t0 t1 t2 s0 s1 a0 a1 a2 a3 a4 a5 a6 a7 s2 s3 s4 s5 s6 s7 s8 s9 s10 s11 t3 t4 t5 t6".split()


def pictures(name, frames, columns, delay):
    with tempfile.TemporaryDirectory() as folder:
        scratch = os.path.join(folder, "image")

        def saved(write, *args, **kw):
            write(scratch, *args, **kw)
            with open(scratch, "rb") as f:
                return f.read()

        sheet, width = image.contact_sheet(frames, columns)
        yield f"gallery/{name}_frames.png", saved(image.write_png, sheet, width=width)
        if delay:
            yield f"gallery/{name}.gif", saved(image.write_gif, frames, delay=delay)


def build(name):
    """{path: contents} of everything derived from one program."""
    entry = suite.ROMS[name]
    program = entry.program()
    out = {f"roms/{file}": blob for file, blob in rom.files(name, program).items()}
    files, frames = golden.record(name, program, entry.frames, suite.TRACED)
    out.update({f"golden/{file}": blob for file, blob in files.items()})
    if entry.columns:
        out.update(pictures(name, frames, entry.columns, entry.delay))
    return out, frames


def registers_table(info):
    cells = [f"`{ABI[i]}` {v}" for i, v in enumerate(info["registers"].split())]
    rows = [cells[i : i + 4] for i in range(0, 32, 4)]
    return ["| x+0 | x+1 | x+2 | x+3 |", "|---|---|---|---|", *("| " + " | ".join(r) + " |" for r in rows)]


def tables(out):
    """{marker: lines} for the plan."""
    info = {name: json.loads(out[f"golden/{name}.json"]) for name in suite.ROMS}
    result = {}
    lines = [
        "| ROM | IMEM words | DMEM words loaded | DMEM words used | Stops at | Instructions | Lines | Line pixels | PC | Lit pixels | Screen FNV-1a 64 |",
        "|---|---|---|---|---|---|---|---|---|---|---|",
    ]
    for name, g in info.items():
        r = json.loads(out[f"roms/{name}.json"])
        lit = g["frames"][-1]["lit"] if g["frames"] else 0
        lines.append(
            f"| `{name}` | {r['imem']['words']} | {r['dmem']['words']} | {g['dmem_words_used']} | {g['stop']} | {g['instructions']:,} "
            f"| {g['graphics'].get('line', 0):,} | {g['graphics'].get('line pixels', 0):,} | `{g['pc']}` | {lit} | `{g['screen']['fnv1a64']}` |"
        )
    result["summary"] = lines
    lines = [
        "| ROM | Instructions | Lines | Line pixels | Products | Graphics steps | Game ticks, CPU | Game ticks, graphics |",
        "|---|---|---|---|---|---|---|---|",
    ]
    for name in suite.DEMOS:
        g, n = info[name]["graphics"], len(info[name]["frames"])
        count = {k: g.get(k, 0) / n for k in ("line", "line pixels", "product", "angle", "clear")}
        # A line, a product and a clear each take one more step to finish.
        steps = count["line pixels"] + count["line"] + 25 * count["product"] + count["angle"] + 2 * count["clear"]
        instructions = info[name]["instructions"] / n
        lines.append(
            f"| `{name}` | {instructions:,.0f} | {count['line']:.0f} | {count['line pixels']:,.0f} | {count['product']:,.0f} "
            f"| {steps:,.0f} | {instructions * INSTRUCTION_GT / 1e6:.1f} million | {steps * STEP_GT / 1e6:.1f} million |"
        )
    result["cost"] = lines
    for name in [*suite.LADDER, "selftest"]:
        g = info[name]
        lines = [f"Halts after **{g['instructions']}** instructions at PC `{g['pc']}`. Registers:", "", *registers_table(g), ""]
        changed = g["dmem_changed"]
        if len(changed) > 40:
            lines.append(f"{len(changed)} words of DMEM change; see `golden/{name}.json`.")
        elif changed:
            lines.append("DMEM words that change: " + ", ".join(f"`{a}` = `{v}`" for a, v in changed.items()) + ".")
        else:
            lines.append("DMEM does not change.")
        lines += ["", f"SHA-256 of all 8 KiB of DMEM: `{g['dmem_after_sha256']}`", "",
                  f"Screen: SHA-256 `{g['screen']['sha256']}`, FNV-1a `{g['screen']['fnv1a64']}`"]  # fmt: skip
        result[name] = lines
    for name in suite.DEMOS:
        g = info[name]
        lines = ["| Frame | Instructions | In total | Lit pixels | Screen FNV-1a 64 |", "|---|---|---|---|---|"]
        before = 0
        for i, f in enumerate(g["frames"]):
            n = f["instructions"]
            lines.append(f"| {i} | {n - before:,} | {n:,} | {f['lit']} | `{f['fnv1a64']}` |")
            before = n
        result[name] = lines
    return result


def fill_in(plan, new):
    """Replace the text between `<!-- NAME -->` and `<!-- end -->` markers."""
    seen = set()

    def replace(m):
        seen.add(m.group(1))
        return f"<!-- {m.group(1)} -->\n" + "\n".join(new[m.group(1)]) + "\n<!-- end -->"

    plan = re.sub(r"<!-- (\w+) -->\n(?:.*?\n)??<!-- end -->", replace, plan, flags=re.S)
    if seen != set(new):
        sys.exit(f"DATALOOP_TEST_PLAN.md lacks the markers of {sorted(set(new) - seen)}")
    return plan


def everything():
    out, ladder = {}, []
    with ProcessPoolExecutor(min(4, os.cpu_count() or 1)) as pool:
        for name, (files, frames) in zip(suite.ROMS, pool.map(build, suite.ROMS)):
            out.update(files)
            if not suite.ROMS[name].frames:
                ladder += frames
    out.update(pictures("ladder", ladder, len(ladder), 0))
    with open(PLAN, encoding="utf-8") as f:
        out["../DATALOOP_TEST_PLAN.md"] = fill_in(f.read(), tables(out)).encode()
    return out


def main():
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--check", action="store_true", help="fail if any committed file is out of date")
    args = ap.parse_args()
    out = everything()
    if args.check:
        stale = []
        for path, blob in out.items():
            try:
                with open(os.path.join(HERE, path), "rb") as f:
                    if f.read() != blob:
                        stale.append(path)
            except OSError:
                stale.append(path)
        for top in ("roms", "golden", "gallery"):
            for folder, _, files in os.walk(os.path.join(HERE, top)):
                paths = (os.path.relpath(os.path.join(folder, f), HERE) for f in files)
                stale += [f"{p} (left over)" for p in paths if p not in out and not p.endswith(".DS_Store")]
        if stale:
            sys.exit("out of date, run build.py: " + ", ".join(sorted(stale)))
        return
    for path, blob in out.items():
        path = os.path.join(HERE, path)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "wb") as f:
            f.write(blob)


if __name__ == "__main__":
    main()
