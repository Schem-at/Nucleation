#!/usr/bin/env python3
"""Load a program into the memory blocks of a built .schem, without rebuilding the hardware.

    flash_program.py write --map cpu.map.json cpu.schem programs/teapot.S teapot.schem
    flash_program.py read  --map cpu.map.json teapot.schem imem
    flash_program.py check --map cpu.map.json teapot.schem programs/teapot.S
"""

import argparse
import sys

from rvkit import rom
from rvkit.asm import AsmError
from rvkit.flash import FlashError, FlashMap, flash
from rvkit.nbt import NbtError
from rvkit.schem import Schem, SchemError


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="command", required=True)
    p = sub.add_parser("write", help="patch a program in and verify it by reading the result back")
    p.add_argument("schem")
    p.add_argument("program", help="a .S source or a ROM .json file")
    p.add_argument("out")
    p = sub.add_parser("read", help="print a bank as hex words")
    p.add_argument("schem")
    p.add_argument("bank")
    p = sub.add_parser("check", help="fail unless the schematic holds this program")
    p.add_argument("schem")
    p.add_argument("program")
    for p in sub.choices.values():
        p.add_argument("--map", required=True, help="flash map describing the memory cells")
    args = ap.parse_args()
    try:
        fmap = FlashMap.load(args.map)
        if args.command == "write":
            changed = flash(args.schem, fmap, rom.load(args.program), args.out)
            for name, bits in changed.items():
                print(f"{name}: {bits} bits changed, read-back verified")
        elif args.command == "read":
            if args.bank not in fmap.banks:
                raise FlashError(f"the map has no bank named {args.bank!r}")
            for word in fmap.read(Schem(args.schem), args.bank):
                print(f"{word:08x}")
        else:
            schem = Schem(args.schem)
            for name, want in rom.load(args.program).items():
                bank = fmap.banks[name]
                want = [*want, *[bank.fill] * (bank.words - len(want))]
                for i, (a, b) in enumerate(zip(fmap.read(schem, name), want)):
                    if a != b:
                        raise FlashError(f"{name}[{i}] holds {a:08x}, the program has {b:08x}")
                print(f"{name}: matches")
    except (AsmError, FlashError, SchemError, NbtError, ValueError, OSError, KeyError) as e:
        sys.exit(f"error: {e}")


if __name__ == "__main__":
    main()
