#!/usr/bin/env python3
"""Repair generated ESM declarations and wasm32 pointer handling."""

from pathlib import Path
import re


ROOT = Path("bindings/js")
RELATIVE_IMPORT = re.compile(r'((?:from|import)\s*[\(]?["\']\./)([^"\']+)(["\'])')


def patch_wasm_pointers(root: Path) -> None:
    """Wasm i32 exports are signed JS numbers; byte offsets must be unsigned.

    Normalize pointers at allocation/read boundaries, never scalar coordinates
    or enum values. This keeps the upper half of wasm32 memory addressable.
    """
    runtime = root / "diplomat-runtime.mjs"
    source = runtime.read_text()
    for signature in [
        "export function readString8(wasm, ptr, len) {",
        "export function readString16(wasm, ptr, len) {",
        "export function ptrRead(wasm, ptr) {",
        "export function resultFlag(wasm, ptr, offset) {",
        "export function enumDiscriminant(wasm, ptr) {",
    ]:
        patched = signature + "\n    ptr >>>= 0; // wasm32 addresses are unsigned, including above 2 GiB."
        if patched not in source:
            if signature not in source:
                raise SystemExit(f"generated runtime changed: {signature}")
            source = source.replace(signature, patched)
    source = re.sub(
        r"((?:const ptr|this\.#buffer|this\.#ptr) = (?:this\.#)?wasm\.diplomat_(?:alloc|buffer_write_create)\([^\n]+\))(?=;)",
        r"\1 >>> 0", source,
    )
    for original, patched in [
        ("this.ptr = ptr;", "this.ptr = ptr >>> 0;"),
        ("new typedArrayKind(arrayBuffer, offset)", "new typedArrayKind(arrayBuffer, offset < 0 ? offset >>> 0 : offset)"),
        ("wasm.memory.buffer, buffer, 2", "wasm.memory.buffer, buffer >>> 0, 2"),
    ]:
        if original not in source and patched not in source:
            raise SystemExit(f"generated runtime changed: {original}")
        source = source.replace(original, patched)

    # An inner string allocation can grow memory and detach the previous view.
    # Also, a Uint32Array length counts elements, not bytes.
    old = "        const destination = new Uint32Array(wasm.memory.buffer, ptr, byteLength);\n"
    if old in source:
        source = source.replace(old, "")
        source = source.replace(
            "            destination[2 * i] = stringsAlloc[i].ptr;",
            "            const destination = new Uint32Array(wasm.memory.buffer, ptr, strings.length * 2);\n"
            "            destination[2 * i] = stringsAlloc[i].ptr;",
        )
    runtime.write_text(source)

    for path in root.glob("*.mjs"):
        if path == runtime:
            continue
        source = path.read_text()
        source = re.sub(
            r"(static _fromFFI\([^\n]*\bptr\b[^\n]*\) \{\n)(?!        ptr >>>= 0;)",
            r"\1        ptr >>>= 0; // unsigned wasm32 address; field values retain their signedness.\n",
            source,
        )
        path.write_text(source)


def patch_declaration(path: Path) -> int:
    source = path.read_text()

    def add_extension(match: re.Match[str]) -> str:
        specifier = match.group(2)
        if Path(specifier).suffix:
            return match.group(0)
        return f"{match.group(1)}{specifier}.mjs{match.group(3)}"

    patched, count = RELATIVE_IMPORT.subn(add_extension, source)
    path.write_text(patched)
    return count


def main() -> None:
    patch_wasm_pointers(ROOT)
    declarations = sorted(ROOT.glob("*.d.ts"))
    if not declarations:
        raise SystemExit("no generated JS declarations found")

    replacements = sum(patch_declaration(path) for path in declarations)
    if replacements == 0:
        raise SystemExit("no extensionless JS declaration imports found; generator shape changed")

    remaining = []
    for path in declarations:
        for match in RELATIVE_IMPORT.finditer(path.read_text()):
            if not Path(match.group(2)).suffix:
                remaining.append(f"{path}:{match.group(0)}")
    if remaining:
        raise SystemExit("extensionless imports remain:\n" + "\n".join(remaining))

    # `region_block_indices` fills a caller buffer (`&mut [u32]`), but the
    # generated JS copies the array into WASM memory and never back. Keep the
    # JS shape `regionBlockIndices(name, start, count) -> Uint32Array`: hand
    # Rust a WASM buffer of `count` cells and return an owned copy of the
    # cells written (a WASM view would not survive memory.grow).
    schematic = ROOT / "Schematic.mjs"
    source = schematic.read_text()
    start = source.index("    regionBlockIndices(regionName, start, out) {")
    end = source.index("\n    }", start)
    method = source[start:end]
    replacements = [
        ("regionBlockIndices(regionName, start, out) {", "regionBlockIndices(regionName, start, count) {"),
        (
            'const outSlice = functionCleanupArena.alloc(diplomatRuntime.DiplomatBuf.sliceWrapper(wasm, diplomatRuntime.DiplomatBuf.slice(wasm, out, "u32")));',
            'const outBuf = diplomatRuntime.DiplomatBuf.slice(wasm, new Uint32Array(count), "u32");\n'
            "        const outSlice = functionCleanupArena.alloc(diplomatRuntime.DiplomatBuf.sliceWrapper(wasm, outBuf));",
        ),
        (
            "return (new Uint32Array(wasm.memory.buffer, diplomatReceive.buffer, 1))[0];",
            "const written = (new Uint32Array(wasm.memory.buffer, diplomatReceive.buffer, 1))[0];\n"
            "            return new Uint32Array(wasm.memory.buffer, outBuf.ptr, written).slice();",
        ),
    ]
    for old, new in replacements:
        if old not in method:
            raise SystemExit(f"regionBlockIndices binding changed: {old!r} not found")
        method = method.replace(old, new)
    schematic.write_text(source[:start] + method + source[end:])
    declaration = ROOT / "Schematic.d.ts"
    old_decl = "regionBlockIndices(regionName: string, start: number, out: Array<number>): number"
    text = declaration.read_text()
    if old_decl not in text:
        raise SystemExit("regionBlockIndices declaration changed")
    declaration.write_text(text.replace(
        old_decl,
        "regionBlockIndices(regionName: string, start: number, count: number): Uint32Array",
    ))

    # Same Diplomat JS limitation for `&mut [u8]` / `&mut [f32]` / `&mut [u32]`
    # out-slice copy methods on `MeshBytes` and `RawMeshExport`: copy written
    # elements back into the caller's TypedArray before the arena frees `outBuf`.
    copy_patches = [
        (ROOT / "MeshBytes.mjs", "u8", "Uint8Array"),
        (ROOT / "SchematicBytes.mjs", "u8", "Uint8Array"),
        (ROOT / "RawMeshExport.mjs", "f32", "Float32Array"),
        (ROOT / "RawMeshExport.mjs", "u32", "Uint32Array"),
        (ROOT / "RawMeshExport.mjs", "u8", "Uint8Array"),
        (ROOT / "Grid2D.mjs", "f32", "Float32Array"),
        (ROOT / "Grid2D.mjs", "u8", "Uint8Array"),
    ]
    for path, dtype, typed_arr in copy_patches:
        if not path.exists():
            continue
        src = path.read_text()
        pattern = re.compile(
            rf'const outSlice = functionCleanupArena\.alloc\(diplomatRuntime\.DiplomatBuf\.sliceWrapper\(wasm, diplomatRuntime\.DiplomatBuf\.slice\(wasm, out, "{dtype}"\)\)\);\n'
            r'\n'
            r'        const result = (wasm\.[A-Za-z0-9_]+\([^)]+\));\n'
            r'\n'
            r'        try \{\n'
            r'            return result;'
        )
        replacement = (
            f'const outBuf = diplomatRuntime.DiplomatBuf.slice(wasm, out, "{dtype}");\n'
            f'        const outSlice = functionCleanupArena.alloc(diplomatRuntime.DiplomatBuf.sliceWrapper(wasm, outBuf));\n\n'
            f'        const result = \\1;\n\n'
            f'        try {{\n'
            f'            if (out && typeof out.set === "function") {{\n'
            f'                out.set(new {typed_arr}(wasm.memory.buffer, outBuf.ptr, result));\n'
            f'            }}\n'
            f'            return result;'
        )
        src, n = pattern.subn(replacement, src)
        if n > 0:
            path.write_text(src)

    # Node16/NodeNext resolves an imported `./Thing.mjs` declaration to
    # `Thing.d.mts`. Keep Diplomat's `.d.ts` files for bundler compatibility
    # and emit ESM declaration companions from the same patched source.
    for path in declarations:
        companion = path.with_name(path.name.removesuffix(".d.ts") + ".d.mts")
        companion.write_text(path.read_text())


if __name__ == "__main__":
    main()
