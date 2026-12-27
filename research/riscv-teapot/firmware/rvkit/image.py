"""PNG and GIF writers for 1-bit frames, so rendering needs no third-party packages."""

import struct
import zlib

from . import platform as hw

DARK, LIT = (24, 16, 12), (255, 196, 96)  # an unlit and a lit redstone lamp


def _scaled_rows(frame, scale, width):
    for bits in frame:
        row = bytes(bits >> x & 1 for x in range(width) for _ in range(scale))
        for _ in range(scale):
            yield row


def write_png(path, frame, scale=1, width=hw.SCREEN_W):
    raw = b"".join(b"\0" + row for row in _scaled_rows(frame, scale, width))

    def chunk(tag, body):
        return struct.pack(">I", len(body)) + tag + body + struct.pack(">I", zlib.crc32(tag + body))

    head = struct.pack(">IIBBBBB", width * scale, len(frame) * scale, 8, 3, 0, 0, 0)
    with open(path, "wb") as f:
        f.write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", head) + chunk(b"PLTE", bytes(DARK + LIT)))
        f.write(chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b""))


def contact_sheet(frames, columns, gap=2, width=hw.SCREEN_W):
    """Tile frames into one frame; returns (rows, width)."""
    sheet = []
    for at in range(0, len(frames), columns):
        group = frames[at : at + columns]
        for y in range(len(group[0])):
            sheet.append(sum(f[y] << i * (width + gap) for i, f in enumerate(group)))
        sheet.extend([0] * gap)
    return sheet[:-gap], columns * (width + gap) - gap


def _lzw(pixels):
    """GIF LZW for 2-colour data with a minimum code size of 2."""
    out, acc, nbits = bytearray(), 0, 0
    clear, end = 4, 5
    table, size, width = {}, 6, 3

    def put(code):
        nonlocal acc, nbits
        acc |= code << nbits
        nbits += width
        while nbits >= 8:
            out.append(acc & 255)
            acc >>= 8
            nbits -= 8

    put(clear)
    prefix = pixels[0]
    for p in pixels[1:]:
        key = (prefix, p)
        if key in table:
            prefix = table[key]
            continue
        put(prefix)
        if size < 4096:
            table[key] = size
            if size == 1 << width and width < 12:
                width += 1
            size += 1
        else:
            put(clear)
            table, size, width = {}, 6, 3
        prefix = p
    put(prefix)
    put(end)
    if nbits:
        out.append(acc & 255)
    return bytes(out)


def write_gif(path, frames, scale=3, delay=8, width=hw.SCREEN_W):
    """Write a looping GIF; `delay` is in hundredths of a second."""
    w, h = width * scale, len(frames[0]) * scale
    with open(path, "wb") as f:
        f.write(b"GIF89a" + struct.pack("<HHBBB", w, h, 0x80, 0, 0) + bytes(DARK + LIT))
        f.write(b"\x21\xff\x0bNETSCAPE2.0\x03\x01\0\0\0")
        for frame in frames:
            data = _lzw(b"".join(_scaled_rows(frame, scale, width)))
            f.write(b"\x21\xf9\x04\x04" + struct.pack("<H", delay) + b"\0\0")
            f.write(b"\x2c" + struct.pack("<HHHHB", 0, 0, w, h, 0) + b"\x02")
            for i in range(0, len(data), 255):
                part = data[i : i + 255]
                f.write(bytes([len(part)]) + part)
            f.write(b"\0")
        f.write(b"\x3b")
