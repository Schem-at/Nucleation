#!/usr/bin/env bash
set -euo pipefail
DIR="$(cd "$(dirname "$0")" && pwd)"
LLVM_BIN="${LLVM_BIN:-/opt/homebrew/opt/llvm/bin}"
LLD_BIN="${LLD_BIN:-/opt/homebrew/opt/lld/bin}"

"$LLVM_BIN/clang" \
    --target=riscv32 \
    -march=rv32im \
    -mabi=ilp32 \
    -O2 \
    -ffreestanding \
    -nostdlib \
    -fno-builtin \
    -fno-pic \
    -c "$DIR/mandelbrot64.c" \
    -o "$DIR/mandelbrot64.o"

"$LLD_BIN/ld.lld" \
    -T "$DIR/link.ld" \
    --gc-sections \
    "$DIR/mandelbrot64.o" \
    -o "$DIR/mandelbrot64.elf"

"$LLVM_BIN/llvm-objcopy" -O binary "$DIR/mandelbrot64.elf" "$DIR/mandelbrot64.bin"

BYTES=$(wc -c < "$DIR/mandelbrot64.bin" | tr -d ' ')
echo "Compiled mandelbrot64.c -> mandelbrot64.bin ($BYTES bytes = $((BYTES / 4)) RV32IM instructions)"
"$LLVM_BIN/llvm-objdump" -d -M no-aliases "$DIR/mandelbrot64.elf"
