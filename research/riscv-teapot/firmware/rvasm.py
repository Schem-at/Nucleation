#!/usr/bin/env python3
"""Assemble an RV32I program into ROM images, or print its listing."""

import argparse
import os
import sys

from rvkit import rom
from rvkit.asm import AsmError, assemble_file


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("source", help="assembly file")
    ap.add_argument("-o", "--out", metavar="DIR", help="write the ROM files here")
    ap.add_argument("--list", action="store_true", help="print addresses, machine words and source")
    args = ap.parse_args()
    try:
        program = assemble_file(args.source)
    except AsmError as e:
        sys.exit(f"error: {e}")
    if args.list:
        for addr, word, text in program.listing:
            print(f"{addr:08x}  {word:08x}  {text}".rstrip())
    name = os.path.splitext(os.path.basename(args.source))[0]
    if args.out:
        os.makedirs(args.out, exist_ok=True)
        for file, blob in rom.files(name, program).items():
            with open(os.path.join(args.out, file), "wb") as f:
                f.write(blob)
    print(f"{name}: {len(program.text)} bytes of code, {len(program.data)} bytes of data", file=sys.stderr)


if __name__ == "__main__":
    main()
