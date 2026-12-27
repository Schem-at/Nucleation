#!/usr/bin/env python3
"""Run a program on the reference emulator and save what the screen shows."""

import argparse
import sys

from rvkit import image, rom
from rvkit.asm import AsmError
from rvkit.emu import Fault, Gpu, Machine


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("program", help="a .S source or a ROM .json file")
    ap.add_argument("--frames", type=int, help="stop after this many frames (default: when the program halts)")
    ap.add_argument("--max-steps", type=int, default=50_000_000)
    ap.add_argument("--line-cycles", type=int, default=1, help="modelled graphics cycles per line pixel")
    ap.add_argument("--cpi", type=int, default=1, help="modelled CPU cycles per instruction")
    ap.add_argument("--png", metavar="PREFIX", help="write PREFIX00.png, PREFIX01.png, ...")
    ap.add_argument("--gif", metavar="FILE", help="write an animation")
    ap.add_argument("--sheet", metavar="FILE", help="write all frames as one PNG, eight per row")
    ap.add_argument("--scale", type=int, default=3, help="screen pixel size in the GIF")
    args = ap.parse_args()
    try:
        code = rom.load(args.program)
        blobs = [b"".join(w.to_bytes(4, "little") for w in code[k]) for k in ("imem", "dmem")]
        cpi = dict.fromkeys(("load", "store", "taken", "other"), args.cpi)
        m = Machine(*blobs, gpu=Gpu(line_cycles=args.line_cycles), cpi=cpi)
        m.run(args.max_steps, args.frames)
    except (AsmError, Fault, ValueError, OSError) as e:
        sys.exit(f"error: {e}")
    frames = m.gpu.frames
    if args.png:
        for i, frame in enumerate(frames):
            image.write_png(f"{args.png}{i:02}.png", frame)
    if args.gif and frames:
        image.write_gif(args.gif, frames, args.scale)
    if args.sheet and frames:
        sheet, width = image.contact_sheet(frames, min(8, len(frames)))
        image.write_png(args.sheet, sheet, width=width)
    print(f"{m.instret} instructions, {m.cycles} cycles, {len(frames)} frames, halted: {m.halted or 'no'}")
    print(f"graphics commands: {dict(m.gpu.counts)}")


if __name__ == "__main__":
    main()
