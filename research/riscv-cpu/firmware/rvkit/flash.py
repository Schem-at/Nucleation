"""Program memories inside a built schematic, described by a JSON flash map.

See README.md, "Flash maps", for the format.
"""

import json
from dataclasses import dataclass

from . import nbt
from .schem import Schem, format_state, parse_state

FORMAT = "nucleation-flash-map/1"


class FlashError(Exception):
    pass


@dataclass
class Part:
    """One block of a bit cell, with its state for bit 0 and bit 1."""

    offset: tuple
    states: tuple  # (parsed zero, parsed one)
    data: tuple  # (block entity for zero, for one), each {"id", "fields"} or None


def _keys(where, obj, required, optional=()):
    if not isinstance(obj, dict):
        raise FlashError(f"{where} must be an object")
    missing = [k for k in required if k not in obj]
    extra = [k for k in obj if k not in (*required, *optional)]
    if missing or extra:
        raise FlashError(f"{where}: missing {missing}, unknown {extra}")


def _vec(where, v):
    if not (isinstance(v, list) and len(v) == 3 and all(type(n) is int for n in v)):
        raise FlashError(f"{where} must be [x, y, z] integers")
    return tuple(v)


def _axes(where, axes, want):
    """Expand axes, fastest-varying first, to a list of offsets."""
    out = [(0, 0, 0)]
    for axis in axes:
        if "offsets" in axis:
            _keys(where, axis, ["offsets"])
            steps = [_vec(where, v) for v in axis["offsets"]]
        else:
            _keys(where, axis, ["count", "step"])
            s = _vec(where, axis["step"])
            steps = [tuple(k * c for c in s) for k in range(axis["count"])]
        out = [tuple(p + q for p, q in zip(a, b)) for b in steps for a in out]
    if len(out) != want:
        raise FlashError(f"{where} describes {len(out)} positions, expected {want}")
    return out


def _entity(where, obj):
    if obj is None:
        return None
    _keys(where, obj, ["id", "fields"])
    fields = {}
    for name, value in obj["fields"].items():
        if type(value) is int:
            fields[name] = (nbt.INT, value)
        elif isinstance(value, str):
            fields[name] = (nbt.STRING, value)
        else:
            raise FlashError(f"{where}: field {name!r} must be an integer or a string")
    return {"id": obj["id"], "fields": fields}


class Bank:
    def __init__(self, name, spec):
        where = f"bank {name!r}"
        _keys(where, spec, ["words", "origin", "word_axes", "bit_axes", "cell"], ["bits", "fill"])
        self.name = name
        self.bits = spec.get("bits", 32)
        self.words = spec["words"]
        self.fill = int(str(spec.get("fill", 0)), 0)
        origin = _vec(f"{where} origin", spec["origin"])
        self.word_at = _axes(f"{where} word_axes", spec["word_axes"], self.words)
        self.bit_at = _axes(f"{where} bit_axes", spec["bit_axes"], self.bits)
        self.origin = origin
        self.parts = []
        for part in spec["cell"]:
            _keys(f"{where} cell", part, ["offset", "zero", "one"], ["zero_entity", "one_entity"])
            states = parse_state(part["zero"]), parse_state(part["one"])
            data = tuple(_entity(f"{where} cell", part.get(k)) for k in ("zero_entity", "one_entity"))
            if (data[0] is None) != (data[1] is None):
                raise FlashError(f"{where} cell: give both zero_entity and one_entity, or neither")
            self.parts.append(Part(_vec(f"{where} cell offset", part["offset"]), states, data))
        if not any(_distinct(p) for p in self.parts):
            raise FlashError(f"{where} cell: the zero and one states cannot be told apart")

    def cell(self, word, bit):
        """[(position, part)] of one stored bit, before the map's coordinate offset."""
        base = [a + b + c for a, b, c in zip(self.origin, self.word_at[word], self.bit_at[bit])]
        return [(tuple(p + q for p, q in zip(base, part.offset)), part) for part in self.parts]


def _distinct(part):
    (n0, p0), (n1, p1) = part.states
    if n0 != n1 or any(p1.get(k, v) != v for k, v in p0.items()):
        return True
    return part.data[0] is not None and any(
        part.data[1]["fields"].get(k, v) != v for k, v in part.data[0]["fields"].items()
    )


def _matches(state, entity, part, bit):
    """A listed property or field must be equal; anything unlisted is ignored."""
    name, props = parse_state(state)
    want_name, want = part.states[bit]
    if name != want_name or any(props.get(k) != v for k, v in want.items()):
        return False
    data = part.data[bit]
    return data is None or (entity is not None and all(entity.get(k) == v for k, v in data["fields"].items()))


class FlashMap:
    def __init__(self, spec):
        _keys("flash map", spec, ["format", "banks"], ["description", "coordinates", "size"])
        if spec["format"] != FORMAT:
            raise FlashError(f"flash map format is {spec['format']!r}, expected {FORMAT!r}")
        self.coordinates = spec.get("coordinates", "local")
        if self.coordinates not in ("local", "world"):
            raise FlashError('coordinates must be "local" or "world"')
        self.size = _vec("size", spec["size"]) if "size" in spec else None
        self.banks = {name: Bank(name, bank) for name, bank in spec["banks"].items()}
        seen = {}
        for bank in self.banks.values():
            for w in range(bank.words):
                for b in range(bank.bits):
                    for pos, _ in bank.cell(w, b):
                        if pos in seen:
                            raise FlashError(f"{bank.name}[{w}].{b} and {seen[pos]} share block {pos}")
                        seen[pos] = f"{bank.name}[{w}].{b}"

    @classmethod
    def load(cls, path):
        with open(path, encoding="utf-8") as f:
            try:
                return cls(json.load(f))
            except json.JSONDecodeError as e:
                raise FlashError(f"{path}: {e}") from None

    def shift(self, schem):
        if self.size and self.size != schem.size:
            raise FlashError(f"the map is for a {self.size} schematic, this one is {schem.size}")
        return schem.offset if self.coordinates == "world" else (0, 0, 0)

    def read(self, schem, name):
        """Decode one bank to a list of words. Raises if any cell is neither 0 nor 1."""
        bank, shift = self.banks[name], self.shift(schem)
        out = []
        for w in range(bank.words):
            value = 0
            for b in range(bank.bits):
                value |= self._read_bit(schem, bank, shift, w, b) << b
            out.append(value)
        return out

    def _read_bit(self, schem, bank, shift, w, b):
        cells = [(tuple(p - s for p, s in zip(pos, shift)), part) for pos, part in bank.cell(w, b)]
        found = [(pos, schem.get(pos), schem.entity_fields(pos), part) for pos, part in cells]
        for bit in (0, 1):
            if all(_matches(state, entity, part, bit) for _, state, entity, part in found):
                return bit
        seen = ", ".join(f"{state} at {pos}" for pos, state, _, _ in found)
        raise FlashError(f"{bank.name}[{w}] bit {b} is neither 0 nor 1: found {seen}")

    def write(self, schem, name, words):
        """Store words, padding with the bank's fill value; returns the number of bits changed.

        The whole bank is decoded first, so a map that does not line up with the
        schematic is rejected before anything is modified.
        """
        bank, shift = self.banks[name], self.shift(schem)
        if len(words) > bank.words:
            raise FlashError(f"{name} holds {bank.words} words, the program needs {len(words)}")
        if any(w >> bank.bits for w in words):
            raise FlashError(f"a word does not fit in {name}'s {bank.bits} bits")
        old = self.read(schem, name)
        changed = 0
        for w, value in enumerate([*words, *[bank.fill] * (bank.words - len(words))]):
            for b in range(bank.bits):
                bit = value >> b & 1
                if old[w] >> b & 1 == bit:
                    continue
                changed += 1
                for pos, part in bank.cell(w, b):
                    pos = tuple(p - s for p, s in zip(pos, shift))
                    current, props = parse_state(schem.get(pos))
                    want_name, want = part.states[bit]
                    merged = {**props, **want} if current == want_name else want
                    schem.set(pos, format_state(want_name, merged))
                    if part.data[bit]:
                        schem.set_entity(pos, part.data[bit]["id"], part.data[bit]["fields"])
        return changed


def flash(schem_path, flash_map, banks, out_path):
    """Write `banks` ({name: words}) and prove it by re-reading the saved file."""
    missing = [n for n in banks if n not in flash_map.banks]
    if missing:
        raise FlashError(f"the map has no bank named {missing[0]!r}")
    schem = Schem(schem_path)
    changed = {name: flash_map.write(schem, name, words) for name, words in banks.items()}
    schem.save(out_path)
    check = Schem(out_path)
    for name, words in banks.items():
        bank = flash_map.banks[name]
        if flash_map.read(check, name) != [*words, *[bank.fill] * (bank.words - len(words))]:
            raise FlashError(f"{name} did not read back correctly from {out_path}")
    return changed
