"""Random-access block reads and writes in Sponge .schem files (versions 2 and 3).

Only the touched blocks, new palette entries and touched block entities change;
everything else in the file is carried through untouched.
"""

import functools
import os
import re
import tempfile

from . import nbt

CHUNK = 32
# Maps a varint byte to 1 when it ends a varint, so starts can be counted quickly.
ENDS = bytes(1 if b < 0x80 else 0 for b in range(256))


class SchemError(Exception):
    pass


@functools.lru_cache(maxsize=None)
def parse_state(text):
    """"minecraft:lever[face=wall]" -> ("minecraft:lever", {"face": "wall"}); do not modify"""
    m = re.fullmatch(r"([a-z0-9_.-]+:[a-z0-9_./-]+)(?:\[(.*)\])?", text.strip())
    if not m:
        raise SchemError(f"not a namespaced block state: {text!r}")
    props = {}
    for pair in filter(None, (m.group(2) or "").split(",")):
        key, eq, value = pair.partition("=")
        if not eq:
            raise SchemError(f"malformed property {pair!r} in {text!r}")
        props[key.strip()] = value.strip()
    return m.group(1), props


def format_state(name, props):
    return name + (f"[{','.join(f'{k}={v}' for k, v in sorted(props.items()))}]" if props else "")


def varint(v):
    out = bytearray()
    while v >= 0x80:
        out.append(v & 0x7F | 0x80)
        v >>= 7
    out.append(v)
    return bytes(out)


class Schem:
    def __init__(self, path):
        self.name, self.root, self.zipped = nbt.load(path)
        body = self.root
        if "Schematic" in body:
            body = body["Schematic"][1]
        self.body = body
        self.version = self._get(body, "Version")
        if self.version not in (2, 3):
            raise SchemError(f"Sponge schematic version {self.version} is not supported")
        self.size = tuple(self._get(body, k) & 0xFFFF for k in ("Width", "Height", "Length"))
        self.offset = tuple(nbt.int_list(body["Offset"][1])) if "Offset" in body else (0, 0, 0)
        self.blocks = self._get(body, "Blocks") if self.version == 3 else body
        self.data_key = "Data" if self.version == 3 else "BlockData"
        self.palette = {k: v for k, (_, v) in self._get(self.blocks, "Palette").items()}
        self.names = {v: k for k, v in self.palette.items()}
        self.data = self._get(self.blocks, self.data_key)
        # (blocks before it, byte offset) for every CHUNK bytes of data.
        self.marks, self.count = [], 0
        ends = self.data.translate(ENDS)
        self.compact = ends.count(1) == len(self.data)
        if self.compact:
            self.count = len(self.data)
        else:
            for at in range(0, len(ends), CHUNK):
                self.marks.append((self.count, at))
                self.count += ends.count(1, at, at + CHUNK)
        w, h, n = self.size
        if self.count != w * h * n:
            raise SchemError(f"block data has {self.count} blocks, dimensions need {w * h * n}")
        self.entities = {}
        if "BlockEntities" in self.blocks:
            for item in self.blocks["BlockEntities"][1][1]:
                self.entities[tuple(nbt.int_list(item["Pos"][1]))] = item
        self.edits = {}
        self.aliases = {}  # other spellings of palette states -> palette index

    @staticmethod
    def _get(compound, key):
        if key not in compound:
            raise SchemError(f"not a Sponge schematic: {key} is missing")
        return compound[key][1]

    def index(self, pos):
        x, y, z = pos
        w, h, n = self.size
        if not (0 <= x < w and 0 <= y < h and 0 <= z < n):
            raise SchemError(f"position {pos} is outside the {w}x{h}x{n} schematic")
        return x + z * w + y * w * n

    def _span(self, index):
        """Byte range of block `index` in the block data."""
        if self.compact:
            return index, index + 1
        lo, hi = 0, len(self.marks)
        while hi - lo > 1:
            mid = (lo + hi) // 2
            lo, hi = (mid, hi) if self.marks[mid][0] <= index else (lo, mid)
        seen, at = self.marks[lo]
        while at and self.data[at - 1] >= 0x80:  # a mark can fall inside a varint
            at -= 1
        for _ in range(index - seen):
            while self.data[at] >= 0x80:
                at += 1
            at += 1
        end = at
        while self.data[end] >= 0x80:
            end += 1
        return at, end + 1

    def get(self, pos):
        index = self.index(pos)
        if index in self.edits:
            return self.names[self.edits[index]]
        start, end = self._span(index)
        value = sum((b & 0x7F) << 7 * i for i, b in enumerate(self.data[start:end]))
        if value not in self.names:
            raise SchemError(f"block at {pos} uses palette index {value}, which does not exist")
        return self.names[value]

    def set(self, pos, state):
        index = self.index(pos)
        value = self.palette.get(state, self.aliases.get(state))
        if value is None:
            wanted = parse_state(state)
            value = next((v for k, v in self.palette.items() if parse_state(k) == wanted), None)
            if value is None:
                value = self.palette[state] = max(self.names, default=-1) + 1
                self.names[value] = state
            self.aliases[state] = value
        self.edits[index] = value

    def entity_fields(self, pos):
        """The block entity's own data as a compound, or None."""
        item = self.entities.get(tuple(pos))
        if item is None:
            return None
        return item["Data"][1] if self.version == 3 and "Data" in item else item

    def set_entity(self, pos, entity_id, fields):
        """Merge typed `fields` into the block entity at `pos`, creating it if needed."""
        item = self.entities.get(tuple(pos))
        if item is None:
            item = {"Pos": (nbt.INTS, nbt.ints(pos))}
            self.entities[tuple(pos)] = item
        item["Id"] = (nbt.STRING, entity_id)
        if self.version == 3:
            item.setdefault("Data", (nbt.COMPOUND, {}))
        self.entity_fields(pos).update(fields)

    def remove_entity(self, pos):
        self.entities.pop(tuple(pos), None)

    def save(self, path):
        pieces, last = [], 0
        for index in sorted(self.edits):
            start, end = self._span(index)
            pieces += [self.data[last:start], varint(self.edits[index])]
            last = end
        pieces.append(self.data[last:])
        self.blocks[self.data_key] = (nbt.BYTES, b"".join(pieces))
        self.blocks["Palette"] = (nbt.COMPOUND, {k: (nbt.INT, v) for k, v in self.palette.items()})
        if self.version == 2 and "PaletteMax" in self.blocks:
            self.blocks["PaletteMax"] = (nbt.INT, max(self.names) + 1)
        if self.entities or "BlockEntities" in self.blocks:
            of = nbt.COMPOUND if self.entities else self.blocks["BlockEntities"][1][0]
            self.blocks["BlockEntities"] = (nbt.LIST, (of, list(self.entities.values())))
        write_atomic(path, nbt.dump(self.name, self.root, self.zipped))


def write_atomic(path, blob):
    """Replace `path` in one step, so an interrupted write never leaves half a file."""
    fd, tmp = tempfile.mkstemp(dir=os.path.dirname(os.path.abspath(path)), prefix=".flash-")
    try:
        with os.fdopen(fd, "wb") as f:
            f.write(blob)
        os.chmod(tmp, 0o644)
        os.replace(tmp, path)
    except BaseException:
        os.unlink(tmp)
        raise
