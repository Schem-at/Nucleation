#!/usr/bin/env python3
"""Load a program into the memory blocks of a built .schem, without rebuilding the hardware.

    flash_program.py write  cpu.schem roms/teapot.bin teapot.schem
    flash_program.py check  teapot.schem roms/teapot.bin
    flash_program.py read   teapot.schem imem
    flash_program.py screen teapot.schem screen.png

A program is a .S source, a ROM .json or a .bin image. Where the memory cells
are comes from a flash map, by default the one for riscv_teapot_v1.schem.
"""

import argparse
import os
import sys

from rvkit import image, rom
from rvkit.asm import AsmError
from rvkit.flash import FlashError, FlashMap, flash
from rvkit.nbt import NbtError
from rvkit.schem import Schem, SchemError

MAP = os.path.join(os.path.dirname(os.path.abspath(__file__)), "maps", "teapot-1.map.json")


def bank(fmap, name):
    if name not in fmap.banks:
        raise FlashError(f"the map has no bank named {name!r}")
    return fmap.banks[name]


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="command", required=True)
    p = sub.add_parser("write", help="patch a program in and verify it by reading the result back")
    p.add_argument("schem")
    p.add_argument("program")
    p.add_argument("out")
    p.add_argument("--clear-screen", action="store_true", help="also turn off every pixel of both screen buffers")
    p = sub.add_parser("check", help="fail unless the schematic holds this program")
    p.add_argument("schem")
    p.add_argument("program")
    p = sub.add_parser("read", help="print a bank as hex words")
    p.add_argument("schem")
    p.add_argument("bank")
    p = sub.add_parser("screen", help="save the visible screen as a PNG")
    p.add_argument("schem")
    p.add_argument("out")
    for p in sub.choices.values():
        p.add_argument("--map", default=MAP, help="flash map describing the memory cells")
    args = ap.parse_args()
    try:
        fmap = FlashMap.load(args.map)
        if args.command == "write":
            banks = rom.load(args.program)
            if args.clear_screen:
                banks.update({name: [0] * bank(fmap, name).words for name in ("front", "back")})
            for name, bits in flash(args.schem, fmap, banks, args.out).items():
                print(f"{name}: {bits} bits changed, read-back verified")
        elif args.command == "read":
            digits = (bank(fmap, args.bank).bits + 3) // 4
            for word in fmap.read(Schem(args.schem), args.bank):
                print(f"{word:0{digits}x}")
        elif args.command == "screen":
            bank(fmap, "front")
            image.write_png(args.out, fmap.read(Schem(args.schem), "front"), scale=3)
        else:
            schem = Schem(args.schem)
            for name, want in rom.load(args.program).items():
                b = bank(fmap, name)
                want = [*want, *[b.fill] * (b.words - len(want))]
                for i, (have, need) in enumerate(zip(fmap.read(schem, name), want)):
                    if have != need:
                        raise FlashError(f"{name}[{i}] holds {have:08x}, the program has {need:08x}")
                print(f"{name}: matches")
    except (AsmError, FlashError, SchemError, NbtError, ValueError, OSError, KeyError) as e:
        sys.exit(f"error: {e}")


if __name__ == "__main__":
    main()
