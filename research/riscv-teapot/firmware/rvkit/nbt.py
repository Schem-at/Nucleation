"""Lossless NBT reading and writing.

A tag is `(type id, value)`. Compounds are dicts of tags (insertion order is
kept), lists are `(element type, [values])`, and arrays stay as raw bytes, so a
file that is read and written back is byte-identical before compression.
"""

import gzip
import struct

END, BYTE, SHORT, INT, LONG, FLOAT, DOUBLE, BYTES, STRING, LIST, COMPOUND, INTS, LONGS = range(13)
FIXED = {BYTE: "b", SHORT: "h", INT: "i", LONG: "q", FLOAT: "I", DOUBLE: "Q"}  # floats as bit patterns
ARRAY_WIDTH = {BYTES: 1, INTS: 4, LONGS: 8}


class NbtError(Exception):
    pass


def load(path):
    """Read a file; returns (root name, root compound, was gzipped)."""
    with open(path, "rb") as f:
        raw = f.read()
    zipped = raw[:2] == b"\x1f\x8b"
    if zipped:
        raw = gzip.decompress(raw)
    try:
        if not raw or raw[0] != COMPOUND:
            raise NbtError("root is not a compound")
        name, at = _string(raw, 1)
        root, at = _read(raw, at, COMPOUND)
    except (IndexError, struct.error, KeyError, UnicodeDecodeError):
        raise NbtError("truncated or malformed NBT") from None
    if at != len(raw):
        raise NbtError("trailing data after the root compound")
    return name, root, zipped


def dump(name, root, zipped=True):
    out = bytearray([COMPOUND])
    _put_string(out, name)
    _write(out, COMPOUND, root)
    return gzip.compress(bytes(out), 6, mtime=0) if zipped else bytes(out)


def _string(b, at):
    n = struct.unpack_from(">H", b, at)[0]
    end = at + 2 + n
    # surrogateescape round-trips Java's modified UTF-8 unchanged
    return b[at + 2 : end].decode("utf-8", "surrogateescape"), end


def _put_string(out, s):
    raw = s.encode("utf-8", "surrogateescape")
    out += struct.pack(">H", len(raw)) + raw


def _read(b, at, kind):
    if kind in FIXED:
        s = struct.Struct(">" + FIXED[kind])
        return s.unpack_from(b, at)[0], at + s.size
    if kind in ARRAY_WIDTH:
        n = struct.unpack_from(">i", b, at)[0]
        end = at + 4 + n * ARRAY_WIDTH[kind]
        if n < 0 or end > len(b):
            raise NbtError("bad array length")
        return b[at + 4 : end], end
    if kind == STRING:
        return _string(b, at)
    if kind == LIST:
        of, n = b[at], struct.unpack_from(">i", b, at + 1)[0]
        at += 5
        items = []
        for _ in range(n):
            v, at = _read(b, at, of)
            items.append(v)
        return (of, items), at
    if kind == COMPOUND:
        out = {}
        while b[at] != END:
            name, after = _string(b, at + 1)
            value, after = _read(b, after, b[at])
            out[name] = (b[at], value)
            at = after
        return out, at + 1
    raise NbtError(f"unknown tag type {kind}")


def _write(out, kind, v):
    if kind in FIXED:
        out += struct.pack(">" + FIXED[kind], v)
    elif kind in ARRAY_WIDTH:
        out += struct.pack(">i", len(v) // ARRAY_WIDTH[kind]) + v
    elif kind == STRING:
        _put_string(out, v)
    elif kind == LIST:
        of, items = v
        out += struct.pack(">Bi", of, len(items))
        for item in items:
            _write(out, of, item)
    else:
        for name, (tag, value) in v.items():
            out.append(tag)
            _put_string(out, name)
            _write(out, tag, value)
        out.append(END)


def ints(values):
    return struct.pack(f">{len(values)}i", *values)


def int_list(raw):
    return list(struct.unpack(f">{len(raw) // 4}i", raw))
