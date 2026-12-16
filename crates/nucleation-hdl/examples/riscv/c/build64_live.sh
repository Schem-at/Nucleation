#!/usr/bin/env bash
set -euo pipefail
DIR="$(cd "$(dirname "$0")" && pwd)"
LLVM_BIN="${LLVM_BIN:-/opt/homebrew/opt/llvm/bin}"
LLD_BIN="${LLD_BIN:-/opt/homebrew/opt/lld/bin}"

"$LLVM_BIN/clang" \
    --target=riscv32 \
    -march=rv32im \
    -mabi=ilp32 \
    -Os \
    -ffreestanding \
    -nostdlib \
    -fno-builtin \
    -fno-pic \
    -c "$DIR/mandelbrot64_live.c" \
    -o "$DIR/mandelbrot64_live.o"

"$LLD_BIN/ld.lld" \
    -T "$DIR/link.ld" \
    --gc-sections \
    "$DIR/mandelbrot64_live.o" \
    -o "$DIR/mandelbrot64_live.elf"

"$LLVM_BIN/llvm-objcopy" -O binary "$DIR/mandelbrot64_live.elf" "$DIR/mandelbrot64_live.bin"

BYTES=$(wc -c < "$DIR/mandelbrot64_live.bin" | tr -d ' ')
echo "Compiled mandelbrot64_live.c -> mandelbrot64_live.bin ($BYTES bytes = $((BYTES / 4)) RV32IM instructions)"
"$LLVM_BIN/llvm-objdump" -d -M no-aliases "$DIR/mandelbrot64_live.elf"
