#!/usr/bin/env python3
"""Normalize deterministic whitespace in Diplomat's generated Kotlin sources,
give `regionBlockIndices` an owned-array shape, and make the `copy*` methods
fill the array they are given."""

import re
from pathlib import Path


ROOT = Path("bindings/kotlin/src/main/kotlin")


def main() -> None:
    files = sorted(ROOT.rglob("*.kt"))
    if not files:
        raise SystemExit(f"no generated Kotlin files found under {ROOT}")

    changed = 0
    for path in files:
        original = path.read_text()
        normalized = "\n".join(line.rstrip() for line in original.splitlines()) + "\n"
        if normalized != original:
            path.write_text(normalized)
            changed += 1

    if changed == 0:
        raise SystemExit("expected generated Kotlin whitespace to normalize, but changed nothing")

    patch_region_block_indices(ROOT / "at/schem/nucleation/Schematic.kt")
    patch_output_arrays(files)


def patch_region_block_indices(path: Path) -> None:
    """`region_block_indices` fills a caller buffer (`&mut [u32]`), but the
    generated Kotlin copies the array into native memory and never back. Keep
    `regionBlockIndices(name, start, count): Result<UIntArray>`: pass a native
    buffer of `count` cells and return the cells written."""
    source = path.read_text()
    replacements = [
        (
            "fun regionBlockIndices(regionName: String, start: UInt, out: UIntArray): Result<UInt> {",
            "fun regionBlockIndices(regionName: String, start: UInt, count: UInt): Result<UIntArray> {",
        ),
        (
            "val outSliceMemory = PrimitiveArrayTools.borrow(out)",
            "val outSliceMemory = PrimitiveArrayTools.borrow(UIntArray(count.toInt()))",
        ),
    ]
    start = source.index("    fun regionBlockIndices(")
    end = source.index("\n    }\n", start)
    method = source[start:end]
    for old, new in replacements:
        if old not in method:
            raise SystemExit(f"regionBlockIndices binding changed: {old!r} not found")
        method = method.replace(old, new)
    ok = "return (nativeOkVal.toUInt()).ok()"
    if ok not in method:
        raise SystemExit("regionBlockIndices binding changed: result conversion not found")
    method = method.replace(
        ok,
        "return PrimitiveArrayTools.getUIntArray(outSliceMemory.slice)"
        ".copyOf(nativeOkVal.toUInt().toInt()).ok()",
    )
    path.write_text(source[:start] + method + source[end:])


OUTPUT_ARRAY_METHOD = re.compile(
    r"^    fun copy\w+\([^\n]*\bout: (Float|UByte|UInt)Array\): \w+ \{\n.*?^    \}\n",
    re.M | re.S,
)


def patch_output_arrays(files: list[Path]) -> None:
    """`&mut [T]` arguments are copied into native memory and never back, so
    `copyInto(0u, bytes)` returned a count and left `bytes` alone. Copy the
    result into `out`. An empty array has no native memory to read."""

    def copy_back(match: re.Match) -> str:
        head = "        try {\n"
        method = match.group(0)
        if method.count(head) != 1:
            raise SystemExit(f"output-array binding changed shape:\n{method}")
        kind = match.group(1)
        return method.replace(
            head,
            head + "            if (out.isNotEmpty()) "
            f"PrimitiveArrayTools.get{kind}Array(outSliceMemory.slice).copyInto(out)\n",
        )

    patched = 0
    for path in files:
        original = path.read_text()
        source, count = OUTPUT_ARRAY_METHOD.subn(copy_back, original)
        patched += count
        if source != original:
            path.write_text(source)
    if patched == 0:
        raise SystemExit("expected generated Kotlin output arrays to patch, but found none")


if __name__ == "__main__":
    main()
