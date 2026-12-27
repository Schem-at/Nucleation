"""ROM images on disk.

`NAME.json` describes a program; next to it, each section is stored as a raw
little-endian binary (`NAME.imem.bin`) and as one hex word per line
(`NAME.imem.hex`, the format Verilog's $readmemh reads).
"""

import hashlib
import json
import os

from . import platform as hw
from .asm import assemble_file, words
from .emu import decode


def describe(name, program):
    used = sorted({decode(w)[0] for w in program.text_words()})
    sections = {}
    for key, blob, base in (("imem", program.text, program.text_base), ("dmem", program.data, program.data_base)):
        blob += b"\0" * (-len(blob) % 4)
        sections[key] = {
            "base": f"{base:#010x}",
            "words": len(blob) // 4,
            "sha256": hashlib.sha256(blob).hexdigest(),
        }
    return {"name": name, "entry": f"{hw.IMEM_BASE:#010x}", "instructions_used": used, **sections}


def files(name, program):
    """Every file of the ROM as {file name: bytes}."""
    out = {f"{name}.json": (json.dumps(describe(name, program), indent=2) + "\n").encode()}
    for key, blob in (("imem", program.text), ("dmem", program.data)):
        blob += b"\0" * (-len(blob) % 4)
        out[f"{name}.{key}.bin"] = blob
        out[f"{name}.{key}.hex"] = "".join(f"{w:08x}\n" for w in words(blob)).encode()
    return out


def load(path):
    """Read `{"imem": words, "dmem": words}` from a .S source or a ROM .json file."""
    if path.endswith(".S"):
        p = assemble_file(path)
        return {"imem": p.text_words(), "dmem": p.data_words()}
    with open(path, encoding="utf-8") as f:
        info = json.load(f)
    out = {}
    for key in ("imem", "dmem"):
        with open(os.path.join(os.path.dirname(path), f"{info['name']}.{key}.bin"), "rb") as f:
            blob = f.read()
        if hashlib.sha256(blob).hexdigest() != info[key]["sha256"]:
            raise ValueError(f"{info['name']}.{key}.bin does not match the checksum in {path}")
        out[key] = words(blob)
    return out
