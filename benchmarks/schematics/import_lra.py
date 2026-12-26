#!/usr/bin/env python3
"""Fetch circuits from the Logical Redstone Archive and make them self-testing.

    python3 benchmarks/schematics/import_lra.py            # all of them
    python3 benchmarks/schematics/import_lra.py mult div   # names containing these

The archive (github.com/mattbatwings/Logical-Redstone-Archive) collects builds
by many authors and states no licence, so nothing from it is stored here. This
script downloads each build from a pinned commit, checks its SHA-256, adds the
typed ports and tests written below, and runs them. The results go to
`external/`, which git ignores. Ask the authors before you redistribute them.

Needs Python 3.9 and network access; builds `schem-bench` with cargo.
"""

import hashlib
import json
import random
import subprocess
import sys
import tempfile
import urllib.parse
import urllib.request
from pathlib import Path

REPO = "mattbatwings/Logical-Redstone-Archive"
COMMIT = "6d054aa0a87d8f58f672625b3e6d0e727bd97016"
HERE = Path(__file__).resolve().parent
OUT = HERE / "external"
SCHEM_BENCH = [
    "cargo", "run", "--release", "-q", "-p", "nucleation",
    "--features", "schem-bench", "--bin", "schem-bench", "--",
]  # fmt: skip

rng = random.Random(0x17A)


def byte():
    return rng.randrange(256)


def column(x, y, z, n, step=(0, 2, 0)):
    return [(x + step[0] * i, y + step[1] * i, z + step[2] * i) for i in range(n)]


def table(ins, outs, rows):
    return {"in": ins, "out": outs, "rows": rows}


def adder():
    calls = [(0, 0, 0), (255, 0, 1), (255, 255, 1), (255, 1, 0), (85, 170, 1)]
    calls += [(byte(), byte(), rng.randrange(2)) for _ in range(95)]
    rows = [[a, b, c, (a + b + c) & 255, (a + b + c) >> 8] for a, b, c in calls]
    return {"vectors": table(["a", "b", "cin"], ["sum", "cout"], rows)}


def multiplier():
    calls = [(0, 1), (1, 1), (255, 255), (255, 16), (128, 128)]
    calls += [(byte(), byte()) for _ in range(59)]
    return {"vectors": table(["a", "b"], ["p"], [[a, b, a * b] for a, b in calls])}


def divider():
    calls = [(255, 16), (250, 16), (100, 16), (255, 8), (99, 2), (255, 255), (0, 1)]
    calls += [(byte(), byte() | 1) for _ in range(57)]
    rows = [[n, d, n // d, n % d] for n, d in calls]
    return {"vectors": table(["n", "d"], ["q", "r"], rows)}


def to_bcd():
    order = [i * 151 % 256 for i in range(256)]
    rows = [[n, n % 10, n // 10 % 10, n // 100] for n in order]
    return {"exhaustive": table(["bin"], ["ones", "tens", "hundreds"], rows)}


def display():
    # This display draws 9 without its bottom bar.
    glyphs = [0x3F, 0x06, 0x5B, 0x4F, 0x66, 0x6D, 0x7D, 0x07, 0x7F, 0x67]
    return {"digits": table(["bcd"], ["seg"], [list(p) for p in enumerate(glyphs)])}


def pulse_register():
    steps = []
    for word in [255, 0, 170, 85, byte(), byte()]:
        steps += [
            {"in": {"d": word}, "wait": 20, "out": {"q": 0}},
            {"in": {"load": 1}, "wait": 60, "out": {"q": 0}},
            {"in": {"d": 255 - word}, "wait": 20, "out": {"q": 0}},
            {"in": {"read": 1}, "wait": 12, "out": {"q": word}},
            {"wait": 48, "out": {"q": 0}},
        ]
    return {"load_then_read": steps}


def register_file():
    # Register 0 always reads 0. A press of the button writes d to rd.
    words = [0] + [byte() for _ in range(15)]
    steps = []
    for i in range(16):
        steps += [
            {"in": {"d": words[i] or 255, "rd": i, "enable": 1}, "wait": 40},
            {"in": {"write": 1}, "wait": 40},
        ]
    for i in range(16):
        j = (i * 7 + 3) % 16
        steps.append({"in": {"ra": i, "rb": j}, "wait": 40, "out": {"a": words[i], "b": words[j]}})
    steps.append({"in": {"enable": 0}, "wait": 40, "out": {"a": 0, "b": 0}})
    return {"write_all_then_read": steps}


# name: (path in Archive/, sha256, inputs, outputs, tests, workload)
CIRCUITS = {
    "carry_lookahead_everywhere_adder8": (
        "ADD_adders-subtractors/ADD005_8-bit_Carry_Look-Everywhere_Adder_CLE/attachments/ADD005_8bit_cle.schem",
        "3b4e13cd09dc8ad0b5770370d6f416e1d8140e2eec416c207ba76d8a79af46ca",
        {"a": column(0, 4, 19, 8, (0, 2, -2)), "b": column(0, 4, 17, 8, (0, 2, -2)), "cin": [(5, 1, 18)]},
        {"sum": column(11, 1, 15, 8, (0, 2, -2)), "cout": [(10, 18, 7)]},
        adder,
        "combinational",
    ),
    "carry_cancel_adder8": (
        "ADD_adders-subtractors/ADD007_8-bit_Carry_Cancel_Adder/attachments/ADD007_8bit_cca_matt.schem",
        "e84894ba1b99618251ca6759b95fbdca31dee926eabca2430075e36e4bbba5e1",
        {"a": column(0, 3, 0, 8), "b": column(0, 3, 3, 8), "cin": [(6, 0, 3)]},
        {"sum": column(16, 3, 1, 8), "cout": [(12, 18, 3)]},
        adder,
        "combinational",
    ),
    "binary_to_bcd8_lra": (
        "BINTOBCD_binary-to-bcd/BINTOBCD001_8-bit_Combinational_Binary_to_BCD/attachments/BINTOBCD001_8bit_comb_binary_to_bcd.schem",
        "14c1562a70afccc31588f931aa47dc97195ef40f4984e0470fbcc40b4d5b8047",
        {"bin": column(0, 5, 0, 8, (2, 0, 0))},
        {
            "ones": column(0, 4, 47, 4, (2, 0, 0)),
            "tens": column(8, 4, 47, 4, (2, 0, 0)),
            "hundreds": column(16, 4, 47, 2, (2, 0, 0)),
        },
        to_bcd,
        "combinational",
    ),
    "fast_bcd_to_7seg": (
        "NUMDISPLAY_number-displays/NUMDISPLAY001_Fast_BCD_to_7seg/attachments/NUMDISPLAY001_fast_bcd_to_7seg.schem",
        "2149a07fbd06c633483b86840f59b7d1ab90eea83d150740f8d23a6f5e53c4a5",
        {"bcd": column(29, 2, 4, 4)},
        {"seg": [(0, 19, 2), (0, 17, 4), (0, 13, 4), (0, 11, 2), (0, 13, 0), (0, 17, 0), (0, 15, 2)]},
        display,
        "combinational",
    ),
    "pulse_read_register8": (
        "REGISTER_registers/REGISTER001_8-bit_Register/attachments/REGISTER001_8bit_register.schem",
        "b454e88873e2e124f161eb7502eb7722489b076917f0da84cf758fb1c40479ea",
        {"d": column(0, 3, 3, 8), "load": [(2, 1, 6)], "read": [(4, 1, 6)]},
        {"q": column(5, 3, 3, 8)},
        pulse_register,
        "sequential",
    ),
    "multiplier8x8_lra": (
        "MULTIPY_multipliers/MULTIPY003_8-bit_5hz_Combinational_Multiplier/attachments/MULTIPY003_8bit_comb_multiplier.schem",
        "94602dcdad670ff8a13fee096f2878417ce4b5c92f2af8a9123fc880bd6011ba",
        {"a": column(59, 6, 23, 8), "b": column(61, 6, 23, 8)},
        {"p": column(0, 1, 12, 16)},
        multiplier,
        "combinational",
    ),
    "divider8": (
        "DIVIDE_dividers/DIVIDE009_8b_5tb_integer_divider/attachments/DIVIDE009_3_33hz_5tpb_8b_divider_zPippo.schem",
        "ecd25496c6b87734581aab36004d3f8f5cc90ee385ce17d0982b60f191aa1332",
        {"n": column(89, 1, 2, 8), "d": column(89, 16, 7, 8)},
        {"q": column(0, 18, 3, 8), "r": column(0, 0, 2, 8)},
        divider,
        "combinational",
    ),
    "register_file16x8": (
        "REGISTERFILE_register-files/REGISTERFILE001_16x_8_bit_Register_File_Dual-read/attachments/REGISTERFILE001_register_file.schem",
        "158370f236d9339d3de9b3f6021572c422f5cfd683fbc3ca0870a3af2db52229",
        {
            "d": column(9, 16, 33, 8),
            "rd": column(11, 4, 34, 4),
            "ra": column(5, 4, 34, 4),
            "rb": column(13, 4, 34, 4),
            "enable": [(9, 1, 36)],
            "write": [(7, 5, 35)],
        },
        {"a": column(1, 17, 0, 8), "b": column(17, 17, 0, 8)},
        register_file,
        "sequential",
    ),
}


def insign(name):
    """The ports, tests and benchmark of a circuit as one Insign book."""
    path, _, inputs, outputs, tests, workload = CIRCUITS[name]
    lines = [f'#$global:cell.name="{name}"', '#$global:cell.version="1.0.0"']
    for side, ports in (("input", inputs), ("output", outputs)):
        for port, cells in ports.items():
            kind = "bool" if len(cells) == 1 else f"unsigned:{len(cells)}"
            for x, y, z in cells:
                # `annotate` puts the chest two blocks west of the build.
                at = f"[{x + 2},{y},{z}]"
                lines.append(f"@io.{port}=rc({at},{at})")
            lines += [
                f'#io.{port}:type="{side}"',
                f'#io.{port}:data_type="{kind}"',
                f'#io.{port}:sort="preserve"',
            ]
    tests = tests()
    for test, body in tests.items():
        rows = body if isinstance(body, list) else body["rows"]
        text = ",\n".join(json.dumps(row, separators=(",", ":")) for row in rows)
        if isinstance(body, list):
            lines.append(f"#$global:test.{test}=[\n{text}]")
        else:
            columns = {k: v for k, v in body.items() if k != "rows"}
            head = json.dumps(columns, separators=(",", ":"))[:-1]
            lines.append(f'#$global:test.{test}={head},\n"rows":[\n{text}]}}')
    lines += [
        f'#$global:bench.workload="{workload}"',
        "#$global:bench.horizon=5000",
        f'#$global:bench.stimulus="{next(iter(tests))}"',
        f'#$global:doc.source="github.com/{REPO}, {path.split("/")[1]}"',
    ]
    return "\n".join(lines) + "\n"


def fetch(path, digest):
    url = f"https://raw.githubusercontent.com/{REPO}/{COMMIT}/" + urllib.parse.quote(f"Archive/{path}")
    with urllib.request.urlopen(url, timeout=30) as reply:
        data = reply.read()
    actual = hashlib.sha256(data).hexdigest()
    if actual != digest:
        raise SystemExit(f"{path}: sha256 is {actual}, expected {digest}")
    return data


def main():
    wanted = sys.argv[1:]
    if any(arg.startswith("-") for arg in wanted):
        print(__doc__)
        return
    names = [n for n in CIRCUITS if not wanted or any(w in n for w in wanted)]
    if not names:
        raise SystemExit("no such circuit; there are: " + ", ".join(CIRCUITS))
    OUT.mkdir(exist_ok=True)
    built = []
    for name in names:
        path, digest, *_ = CIRCUITS[name]
        with tempfile.TemporaryDirectory() as tmp:
            source, book = Path(tmp, "in.schem"), Path(tmp, "tests.insign")
            source.write_bytes(fetch(path, digest))
            book.write_text(insign(name))
            target = OUT / f"{name}.schem"
            subprocess.run(
                [*SCHEM_BENCH, "annotate", source, book, "--out", target],
                check=True,
                cwd=HERE,
            )
            built.append(target)
    sys.exit(subprocess.run([*SCHEM_BENCH, "test", *built], cwd=HERE).returncode)


if __name__ == "__main__":
    main()
