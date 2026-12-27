import copy
import glob
import json
import os
import random
import subprocess
import sys
import tempfile
import unittest

from rvkit import nbt, rom
from rvkit.flash import FlashError, FlashMap, flash
from rvkit.schem import Schem, SchemError, parse_state, varint

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
MAP = os.path.join(ROOT, "tests", "comparator.map.json")  # a harder cell than the real one
# The previous computer stands in for the new one: a full-size schematic with bulb memories.
SYNTH = os.path.join(ROOT, "..", "..", "riscv-teapot", "synth")
TEAPOT_MAP = os.path.join(ROOT, "tests", "fixtures", "teapot-1.map.json")
TEAPOT_SCHEM = os.path.join(SYNTH, "riscv_teapot_v1.schem")
SYNTH_MAP = os.path.join(SYNTH, "riscv_teapot_v1.map.json")  # written by the generator
SHOWCASE = os.path.join(SYNTH, "riscv_teapot_flashed_teapot.schem")
CORPUS = os.path.join(ROOT, "..", "..", "..", "benchmarks", "schematics")
FACING = "minecraft:comparator[facing=north,mode=subtract,powered=false]"
REPEATER = "minecraft:repeater[delay=1,facing=west,locked=true,powered=false]"


def blank(path, version=3, wide=False, offset=(0, 0, 0)):
    """A stand-in for the CPU build: both memories of the test map, all bits 0, amid other blocks.

    With `wide`, the palette is large enough that block indices take two bytes.
    """
    w, h, n = 86, 66, 34
    rng = random.Random(1)
    filler = [f"minecraft:test_{i}" for i in range(300 if wide else 5)]
    palette = {k: i for i, k in enumerate([*filler, "minecraft:stone", FACING, REPEATER])}
    grid = rng.choices(range(len(filler)), k=w * h * n)
    entities = []
    for bank in FlashMap.load(MAP).banks.values():
        index = {name: i for name, i in ((parse_state(k)[0], i) for k, i in palette.items())}
        for word in range(bank.words):
            for bit in range(bank.bits):
                for (x, y, z), part in bank.cell(word, bit):
                    name = part.states[0][0]
                    grid[x + z * w + y * w * n] = index[name]
                    if part.data[0]:
                        e = {"Pos": (nbt.INTS, nbt.ints((x, y, z))), "Id": (nbt.STRING, name)}
                        fields = {"OutputSignal": (nbt.INT, 0), "keep": (nbt.STRING, "me")}
                        entities.append({**e, **({"Data": (nbt.COMPOUND, fields)} if version == 3 else fields)})
    data = b"".join(varint(v) for v in grid)
    blocks = {
        "Palette": (nbt.COMPOUND, {k: (nbt.INT, v) for k, v in palette.items()}),
        ("Data" if version == 3 else "BlockData"): (nbt.BYTES, data),
        "BlockEntities": (nbt.LIST, (nbt.COMPOUND, entities)),
    }
    body = {
        "Version": (nbt.INT, version), "DataVersion": (nbt.INT, 3700), "Width": (nbt.SHORT, w),
        "Height": (nbt.SHORT, h), "Length": (nbt.SHORT, n), "Offset": (nbt.INTS, nbt.ints(offset)),
        "Metadata": (nbt.COMPOUND, {"Name": (nbt.STRING, "blank"), "f": (nbt.DOUBLE, 0x7FF8000000000001)}),
    }  # fmt: skip
    if version == 3:
        root = {"Schematic": (nbt.COMPOUND, {**body, "Blocks": (nbt.COMPOUND, blocks)})}
    else:
        root = {**body, "PaletteMax": (nbt.INT, len(palette)), **blocks}
    with open(path, "wb") as f:
        f.write(nbt.dump("Schematic" if version == 2 else "", root))


class Base(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = tmp.name
        self.hw, self.out = os.path.join(self.dir, "hw.schem"), os.path.join(self.dir, "out.schem")
        with open(MAP, encoding="utf-8") as f:
            self.spec = json.load(f)


class Flashing(Base):
    def flash_and_compare(self, **kw):
        blank(self.hw, **kw)
        fmap = FlashMap.load(MAP)
        code = rom.load(os.path.join(ROOT, "programs", "bouncing_cube.S"))
        flash(self.hw, fmap, code, self.out)
        before, after = Schem(self.hw), Schem(self.out)
        self.assertEqual(fmap.read(after, "imem")[: len(code["imem"])], code["imem"])
        self.assertEqual(set(fmap.read(after, "imem")[len(code["imem"]) :]), {0x6F})
        cells = {
            pos for bank in fmap.banks.values() for w in range(bank.words) for b in range(bank.bits)
            for pos, _ in bank.cell(w, b)
        }  # fmt: skip
        w, h, n = before.size
        rng = random.Random(3)
        outside = ((rng.randrange(w), rng.randrange(h), rng.randrange(n)) for _ in range(20_000))
        for pos in outside:
            if pos not in cells:
                self.assertEqual(before.get(pos), after.get(pos), pos)
        return before, after

    def test_version_3(self):
        before, after = self.flash_and_compare()
        self.assertEqual(before.root["Schematic"][1]["Metadata"], after.root["Schematic"][1]["Metadata"])
        # Unlisted properties and block entity fields survive.
        lit = [p for p in after.entities if "powered=true" in after.get(p)]
        self.assertTrue(lit)
        self.assertIn("facing=north", after.get(lit[0]))
        self.assertEqual(after.entity_fields(lit[0]), {"OutputSignal": (nbt.INT, 2), "keep": (nbt.STRING, "me")})

    def test_version_2_with_two_byte_indices(self):
        self.flash_and_compare(version=2, wide=True)


class Reprogramming(Base):
    def test_programs_replace_each_other(self):
        blank(self.hw)
        fmap = FlashMap.load(MAP)
        cube, fib = (rom.load(os.path.join(ROOT, "programs", f"{n}.S")) for n in ("bouncing_cube", "dl02_branch_fib"))
        flash(self.hw, fmap, fib, self.out)
        direct = Schem(self.out)
        flash(self.hw, fmap, cube, self.out)
        flash(self.out, fmap, fib, self.out)
        again = Schem(self.out)
        for name in fmap.banks:
            self.assertEqual(fmap.read(direct, name), fmap.read(again, name))
        self.assertEqual(sum(flash(self.out, fmap, fib, self.out).values()), 0)

    def test_world_coordinates(self):
        blank(self.hw, offset=(-7, 60, 1000))
        self.spec["coordinates"] = "world"
        for bank in self.spec["banks"].values():
            bank["origin"] = [a + b for a, b in zip(bank["origin"], (-7, 60, 1000))]
        flash(self.hw, FlashMap(self.spec), {"imem": [0x13]}, self.out)
        self.assertEqual(FlashMap.load(MAP).read(Schem(self.out), "imem")[0], 0x13)


class Safety(Base):
    def test_misaligned_map_is_rejected_and_nothing_is_written(self):
        blank(self.hw)
        self.spec["banks"]["imem"]["origin"][0] += 1
        with self.assertRaisesRegex(FlashError, "neither 0 nor 1"):
            flash(self.hw, FlashMap(self.spec), {"imem": [1]}, self.out)
        self.assertFalse(os.path.exists(self.out))

    def test_program_too_large(self):
        blank(self.hw)
        with self.assertRaisesRegex(FlashError, "holds 256 words"):
            flash(self.hw, FlashMap(self.spec), {"dmem": [0] * 257}, self.out)

    def test_bad_maps(self):
        def spoil(change):
            spec = copy.deepcopy(self.spec)
            change(spec, spec["banks"]["imem"])
            return spec

        for change, message in (
            (lambda s, b: s.update(format="x"), "format is"),
            (lambda s, b: b.update(words=1000), "describes 256 positions"),
            (lambda s, b: b.update(colour=1), "unknown"),
            (lambda s, b: b["cell"][0].update(one="minecraft:stone"), "cannot be told apart"),
            (lambda s, b: b["bit_axes"][0].update(step=[0, 0, 0]), "share block"),
            (lambda s, b: b.update(origin=[1, 2]), "integers"),
        ):
            with self.assertRaisesRegex(FlashError, message):
                FlashMap(spoil(change))
        self.spec["size"] = [1, 2, 3]
        blank(self.hw)
        with self.assertRaisesRegex(FlashError, "the map is for"):
            FlashMap(self.spec).read(Schem(self.hw), "imem")

    def test_not_a_schematic(self):
        for blob in (b"", b"hello", b"\x0a\0\0\0", nbt.dump("", {"a": (nbt.INT, 1)})):
            with open(self.hw, "wb") as f:
                f.write(blob)
            with self.assertRaises((nbt.NbtError, SchemError)):
                Schem(self.hw)


class NucleationFiles(Base):
    """Files saved by Nucleation itself, from the repository's benchmark corpus."""

    def test_saving_changes_nothing_but_the_edit(self):
        paths = sorted(glob.glob(os.path.join(CORPUS, "*", "*.schem")), key=os.path.getsize)[:12]
        self.assertTrue(paths)
        for path in paths:
            a = Schem(path)
            a.save(self.out)
            b = Schem(self.out)
            self.assertEqual(nbt.dump("", a.root, False), nbt.dump("", b.root, False), path)
            pos = tuple(n // 2 for n in b.size)
            b.set(pos, "minecraft:test_block[a=b]")
            b.save(self.out)
            c = Schem(self.out)
            w, h, n = c.size
            for i in range(0, w * h * n, max(1, w * h * n // 500)):
                p = (i % w, i // (w * n), i // w % n)
                self.assertEqual(c.get(p), "minecraft:test_block[a=b]" if p == pos else a.get(p), (path, p))


class Teapot1(Base):
    """The previous build, riscv_teapot_v1.schem, which is never written to."""

    split = True

    # riscv-teapot/SPEC.md 5.2, 5.3, 5.4 and 5.1, copied by hand: block of bit b of word w.
    SPEC = {
        "imem": lambda w, b: ((w % 64) * 2, b * 2, w // 64),
        "dmem": lambda w, b: ((w % 64) * 2, 64 + b * 2, w // 64),
        "registers": lambda r, b: (r * 2, b * 2, 18),
        "front": lambda py, px: (px, 127 - py, 45),
        "back": lambda py, px: (px, 127 - py, 41),
    }

    def test_map_follows_the_specification(self):
        fmap = FlashMap.load(TEAPOT_MAP)
        self.assertEqual({n: (b.words, b.bits) for n, b in fmap.banks.items()}, {
            "imem": (1024, 32), "dmem": (1024, 32), "registers": (32, 32), "front": (128, 128), "back": (128, 128),
        })  # fmt: skip
        for name, bank in fmap.banks.items():
            for w in range(bank.words):
                for b in range(bank.bits):
                    ((pos, part),) = bank.cell(w, b)
                    self.assertEqual(pos, self.SPEC[name](w, b))
                    bulbs = [("minecraft:waxed_copper_bulb", {"lit": v, "powered": "false"}) for v in ("false", "true")]
                    self.assertEqual(list(part.states), bulbs)

    def test_map_agrees_with_the_generator(self):
        ours, theirs = FlashMap.load(TEAPOT_MAP), FlashMap.load(SYNTH_MAP)
        self.assertEqual(ours.size, theirs.size)
        for name, bank in theirs.banks.items():
            mine = ours.banks[name]
            self.assertEqual(
                (mine.words, mine.bits, mine.fill, mine.origin, mine.word_at, mine.bit_at),
                (bank.words, bank.bits, bank.fill, bank.origin, bank.word_at, bank.bit_at),
            )

    def reprogram(self, first, second):
        """Flash one image over another; every block must be what SPEC says, and no other may change."""
        for name, source in ((first, TEAPOT_SCHEM), (second, self.out)):
            code = rom.load(os.path.join(ROOT, "roms", f"{name}.bin"))
            flash(source, FlashMap.load(TEAPOT_MAP), code, self.out)
        want = {}
        for bank in ("imem", "dmem"):
            for w in range(1024):
                value = code[bank][w] if w < len(code[bank]) else 0
                for b in range(32):
                    want[self.SPEC[bank](w, b)] = value >> b & 1
        before, after = Schem(TEAPOT_SCHEM), Schem(self.out)
        self.assertEqual((after.size, after.offset, after.palette), (before.size, before.offset, before.palette))
        w, _, n = after.size
        bulbs = [after.palette[f"minecraft:waxed_copper_bulb[lit={v},powered=false]"] for v in ("false", "true")]
        self.assertTrue(before.compact and after.compact)  # one byte per block
        expected = bytearray(before.data)
        for (x, y, z), bit in want.items():
            expected[x + z * w + y * w * n] = bulbs[bit]
        self.assertTrue(bytes(expected) == after.data)

    def test_dl05_pair_differs_only_in_imem_bulbs(self):
        self.reprogram("dl05_prog_a", "dl05_prog_b")
        b = Schem(self.out)
        self.reprogram("dl05_prog_b", "dl05_prog_a")
        a = Schem(self.out)
        self.assertEqual(a.palette, b.palette)
        w, _, n = a.size
        flipped = {(i % w, i // (w * n), i // w % n) for i, (p, q) in enumerate(zip(a.data, b.data)) if p != q}
        imem = {self.SPEC["imem"](word, bit) for word in range(1024) for bit in range(32)}
        self.assertTrue(flipped and flipped <= imem)
        codes = [rom.load(os.path.join(ROOT, "roms", f"dl05_prog_{x}.bin")) for x in "ab"]
        self.assertEqual([c["dmem"] for c in codes], [[], []])
        words = [c["imem"] + [0] * (1024 - len(c["imem"])) for c in codes]
        self.assertEqual(len(flipped), sum((p ^ q).bit_count() for p, q in zip(*words)))

    def test_teapot_then_life(self):
        self.reprogram("teapot", "life")

    def test_life_then_teapot(self):
        self.reprogram("life", "teapot")

    def test_bouncing_cube_then_selftest(self):
        self.reprogram("bouncing_cube", "selftest")


class CommandLine(Base):
    def run_tool(self, *args):
        return subprocess.run([sys.executable, *args], cwd=ROOT, capture_output=True, text=True)

    def test_write_check_read(self):
        blank(self.hw)
        fib, cube = "programs/dl02_branch_fib.S", "programs/bouncing_cube.S"
        r = self.run_tool("flash_program.py", "write", "--map", MAP, self.hw, fib, self.out)
        self.assertEqual((r.returncode, r.stderr), (0, ""))
        self.assertIn("read-back verified", r.stdout)
        self.assertEqual(self.run_tool("flash_program.py", "check", "--map", MAP, self.out, fib).returncode, 0)
        r = self.run_tool("flash_program.py", "check", "--map", MAP, self.out, cube)
        self.assertRegex(r.stderr, r"error: imem\[\d+\] holds")
        r = self.run_tool("flash_program.py", "read", "--map", MAP, self.out, "imem")
        self.assertEqual(int(r.stdout.split()[0], 16), rom.load(os.path.join(ROOT, fib))["imem"][0])

    def test_map_next_to_the_schematic_and_screen(self):
        tool, png = "flash_program.py", os.path.join(self.dir, "screen.png")
        given = ("--map", TEAPOT_MAP)
        # The build itself is dark; the showcase next to it has a picture on its screen.
        lit = {}
        for schem, where in ((TEAPOT_SCHEM, ()), (SHOWCASE, given)):  # the first has its own map file
            r = self.run_tool(tool, "read", *where, schem, "front")
            lit[schem] = sum(int(row, 16).bit_count() for row in r.stdout.split())
        self.assertEqual(lit[TEAPOT_SCHEM], 0)
        self.assertGreater(lit[SHOWCASE], 0)
        r = self.run_tool(tool, "write", TEAPOT_SCHEM, "roms/teapot.bin", self.out)
        self.assertEqual((r.returncode, r.stderr), (0, ""))
        self.assertRegex(self.run_tool(tool, "check", self.out, "roms/teapot.bin").stderr, "No such file.*out.map.json")
        self.assertEqual(self.run_tool(tool, "check", *given, self.out, "roms/teapot.bin").returncode, 0)
        r = self.run_tool(tool, "write", *given, "--clear-screen", SHOWCASE, "roms/teapot.bin", self.out)
        self.assertEqual((r.returncode, r.stderr), (0, ""))
        self.assertIn(f"front: {lit[SHOWCASE]} bits changed", r.stdout)
        self.assertEqual(self.run_tool(tool, "screen", *given, self.out, png).returncode, 0)
        with open(png, "rb") as f:
            self.assertEqual(f.read(4), b"\x89PNG")


if __name__ == "__main__":
    unittest.main()
