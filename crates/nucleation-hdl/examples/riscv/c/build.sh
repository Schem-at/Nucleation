#!/usr/bin/env bash
set -euo pipefail
DIR="$(cd "$(dirname "$0")" && pwd)"
LLVM_BIN="${LLVM_BIN:-/opt/homebrew/opt/llvm/bin}"
LLD_BIN="${LLD_BIN:-/opt/homebrew/opt/lld/bin}"

"$LLVM_BIN/clang" \
    --target=riscv32 \
    -march=rv32i \
    -mabi=ilp32 \
    -Os \
    -ffreestanding \
    -nostdlib \
    -fno-builtin \
    -fno-pic \
    -c "$DIR/mandelbrot.c" \
    -o "$DIR/mandelbrot.o"

"$LLD_BIN/ld.lld" \
    -T "$DIR/link.ld" \
    --gc-sections \
    "$DIR/mandelbrot.o" \
    -o "$DIR/mandelbrot.elf"

"$LLVM_BIN/llvm-objcopy" -O binary "$DIR/mandelbrot.elf" "$DIR/mandelbrot.bin"

BYTES=$(wc -c < "$DIR/mandelbrot.bin" | tr -d ' ')
echo "Compiled mandelbrot.c -> mandelbrot.bin ($BYTES bytes = $((BYTES / 4)) RV32I instructions)"
"$LLVM_BIN/llvm-objdump" -d -M no-aliases "$DIR/mandelbrot.elf"
