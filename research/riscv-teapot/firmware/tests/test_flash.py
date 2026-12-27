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
MAP = os.path.join(ROOT, "maps", "example.map.json")
CORPUS = os.path.join(ROOT, "..", "..", "..", "benchmarks", "schematics")
FACING = "minecraft:comparator[facing=north,mode=subtract,powered=false]"
REPEATER = "minecraft:repeater[delay=1,facing=west,locked=true,powered=false]"


def blank(path, version=3, wide=False, offset=(0, 0, 0)):
    """A stand-in for the CPU build: both memories of the example map, all bits 0, amid other blocks.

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
        code = rom.load(os.path.join(ROOT, "programs", "teapot.S"))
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
        teapot, life = (rom.load(os.path.join(ROOT, "programs", f"{n}.S")) for n in ("teapot", "life"))
        flash(self.hw, fmap, life, self.out)
        direct = Schem(self.out)
        flash(self.hw, fmap, teapot, self.out)
        flash(self.out, fmap, life, self.out)
        again = Schem(self.out)
        for name in fmap.banks:
            self.assertEqual(fmap.read(direct, name), fmap.read(again, name))
        self.assertEqual(sum(flash(self.out, fmap, life, self.out).values()), 0)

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


class CommandLine(Base):
    def run_tool(self, *args):
        return subprocess.run([sys.executable, *args], cwd=ROOT, capture_output=True, text=True)

    def test_write_check_read(self):
        blank(self.hw)
        life, teapot = "programs/life.S", "programs/teapot.S"
        r = self.run_tool("flash_program.py", "write", "--map", MAP, self.hw, life, self.out)
        self.assertEqual((r.returncode, r.stderr), (0, ""))
        self.assertIn("read-back verified", r.stdout)
        self.assertEqual(self.run_tool("flash_program.py", "check", "--map", MAP, self.out, life).returncode, 0)
        r = self.run_tool("flash_program.py", "check", "--map", MAP, self.out, teapot)
        self.assertRegex(r.stderr, r"error: imem\[\d+\] holds")
        r = self.run_tool("flash_program.py", "read", "--map", MAP, self.out, "imem")
        self.assertEqual(int(r.stdout.split()[0], 16), rom.load(os.path.join(ROOT, life))["imem"][0])


if __name__ == "__main__":
    unittest.main()
