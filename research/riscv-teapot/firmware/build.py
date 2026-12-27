#!/usr/bin/env python3
"""Rebuild everything derived from the programs: roms/ and gallery/.

    python3 build.py           # rewrite the files
    python3 build.py --check   # fail if any committed file is out of date
"""

import argparse
import os
import sys
import tempfile
from concurrent.futures import ProcessPoolExecutor

from rvkit import image, rom
from rvkit.asm import assemble_file
from rvkit.emu import Machine

HERE = os.path.dirname(os.path.abspath(__file__))
# Program -> (frames to render, columns of the overview image, GIF frame time in 1/100 s)
PROGRAMS = {"teapot": (24, 6, 8), "life": (30, 6, 10), "bouncing_cube": (64, 8, 5), "selftest": (1, 1, 100)}


def render(name):
    """{path: contents} of everything derived from one program."""
    with tempfile.TemporaryDirectory() as folder:
        return render_in(name, folder)


def render_in(name, folder):
    program = assemble_file(os.path.join(HERE, "programs", f"{name}.S"))
    out = {f"roms/{file}": blob for file, blob in rom.files(name, program).items()}
    count, columns, delay = PROGRAMS[name]
    # Life repeats every 30 generations once the first glider has reached the eater.
    settle = 120 if name == "life" else 0
    frames = Machine(program.text, program.data).run(frames=settle + count).gpu.frames[settle:]
    images = {f"gallery/{name}/frame_{i:02}.png": (image.write_png, frame) for i, frame in enumerate(frames)}
    if count > 1:
        sheet, width = image.contact_sheet(frames, columns)
        images[f"gallery/{name}_frames.png"] = lambda path: image.write_png(path, sheet, width=width)
        images[f"gallery/{name}.gif"] = lambda path: image.write_gif(path, frames, delay=delay)
    else:
        images = {f"gallery/{name}.png": (image.write_png, frames[0])}
    scratch = os.path.join(folder, "image")
    for path, draw in images.items():
        draw[0](scratch, draw[1]) if isinstance(draw, tuple) else draw(scratch)
        with open(scratch, "rb") as f:
            out[path] = f.read()
    return out


def main():
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--check", action="store_true", help="fail if any committed file is out of date")
    args = ap.parse_args()
    stale = []
    with ProcessPoolExecutor(len(PROGRAMS)) as pool:
        for files in pool.map(render, PROGRAMS):
            for path, blob in files.items():
                path = os.path.join(HERE, path)
                if args.check:
                    try:
                        with open(path, "rb") as f:
                            same = f.read() == blob
                    except OSError:
                        same = False
                    if not same:
                        stale.append(os.path.relpath(path, HERE))
                else:
                    os.makedirs(os.path.dirname(path), exist_ok=True)
                    with open(path, "wb") as f:
                        f.write(blob)
    if stale:
        sys.exit("out of date, run build.py: " + ", ".join(stale))


if __name__ == "__main__":
    main()
