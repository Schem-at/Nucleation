# Data-loop test plan

How to find out whether the redstone computer computes, one stage of the data
loop at a time, before it runs the teapot. Every program below is in
[`firmware/programs/`](firmware/programs/), assembled in `firmware/roms/`, and
has a golden reference in `firmware/golden/` that says what a correct computer
holds and shows.

**What is verified so far:** the references come from the Python emulator. A
separately written Rust model (`riscv-teapot/rtl/sim_rtl.rs`) reproduces every
traced instruction, frame, register dump and DMEM image. QEMU's RISC-V core gives
the same final state for every ROM except `selftest`, which needs the instruction
counter. None of it has run in redstone yet; that is what this plan is for.

## 1. Order

Run the steps in this order. Each one relies only on what the steps before it
have proven, so the first failure names the broken part.

| Step | ROM | Newly proven | Look here first if it fails |
|---|---|---|---|
| 1 | `dl01_alu_loop` | fetch, immediates, register file → ALU → write back, all 32 registers, x0 | first differing line of the trace; bit skew, carry chain, write-back timing |
| 2 | `dl02_branch_fib` | comparator → PC, link register, a first word store, clear, plot, swap | `s1`: the zero bits are the wrong branches |
| 3 | `dl03_mem_bytes` | byte and halfword lanes, sign extension, all 11 word address lines | the register that differs, see the comments in the source |
| 4 | `dl04_gpu_lines` | MMIO reads, sine table, multiplier, line drawing in all octants | which of the eight rays is missing; `s2` to `s5` |
| 5 | `dl05_prog_a`, then `dl05_prog_b` | another program by changing only IMEM bulbs | `a0`: which program ran |
| 6 | `selftest` | 91 more single checks | the test number in DMEM word 0 and `gp` |
| 7 | `bouncing_cube`, `teapot_fast`, `life`, `teapot` | everything together, from the fewest instructions per frame to the most | first differing frame |

`dl01` to `dl03` together notice any computational, memory or control instruction
that behaves like another one of its kind (`tests/test_dataloop.py` tries all
pairs). `dl03` notices any DMEM address line stuck at 0 or 1.

## 2. What the hardware has to provide

The programs assume the register map of [`riscv-teapot/SPEC.md`](../riscv-teapot/SPEC.md)
section 4 and these memories:

| Address | Size | |
|---|---|---|
| `0x0000_0000` | 8 KiB, 2,048 words | IMEM, also readable with `LW` |
| `0x1000_0000` | 8 KiB, 2,048 words | DMEM; `sp` starts at `0x1000_2000` |
| `0x4000_0000` | 80 bytes | graphics and math registers, word access only |

- **There is no separate clear or swap register.** Clear is bit 0 and swap bit 1
  of `FB_CMD` at offset 0x00. A clear fills with `FB_COLOR`, so programs set that first.
- **BUSY has to be true early enough.** Programs read `FB_STATUS` before every
  store to a drawing register. If a line is still being drawn when the next
  instruction reads `FB_STATUS`, bit 0 must already be 1.
- **The other bits of `FB_STATUS` must stay the same between two swaps.** The fast
  programs compare the whole word with the one they read when the unit was idle.
- **DMEM has to be built in full for `teapot_fast`**, whose tables take 1,502 words.
  1,024 words are enough to hold the data of every other ROM, but `teapot` also
  uses 545 words after its data, and the stack at the top.
- **A reset clears the registers** for the dumps below to match in full. The
  ladder's results do not depend on it: registers a program never writes are the
  only ones that may differ. `selftest` needs `FRAME_COUNT` to be 0.
- `EBREAK` stops the CPU with the PC still at the `EBREAK`.

## 3. Comparing a run

For each ROM, flash `roms/NAME.imem.hex` and `roms/NAME.dmem.hex`, reset, and run
until the computer halts or, for the demos, until the given swap. Then compare
with `golden/NAME.json`:

| Field | Meaning |
|---|---|
| `stop` | `ebreak`, or `frame N`: the state is the one right after swap number N |
| `instructions` | retired until then, including the `EBREAK` or the store that swaps |
| `pc`, `registers` | at that point; `registers` is x0 to x31 |
| `dmem_changed` | every word that differs from the flashed image |
| `dmem_after_sha256` | of all 8,192 bytes |
| `mmio` | registers of the graphics unit |
| `graphics` | clears, swaps, plots, lines, and pixels drawn by lines, clipped ones included |
| `screen` | hashes of the visible screen, all dark if nothing was shown |
| `frames` | per swap: instructions so far, lit pixels, hashes, registers |

**Screens.** `golden/NAME/frame_00.pbm` is the first frame, and so on: an 11-byte
header `P4\n128 128\n`, then 16 bytes per row from the top. The leftmost pixel is
bit 7 of the first byte, and 1 is lit. The hashes are over these 2,048 bytes
without the header. FNV-1a (64 bit) is there because it takes three lines to write.

**Traces.** `golden/NAME.trace` has one line for each of the first 4,000
instructions, in hexadecimal, with `-` for what does not apply:

```text
# pc insn rd value op address data
000001cc 0152a023 - - sw 10000000 76e40c58
```

`value` is what `rd` holds afterwards; `op` and `address` belong to loads and
stores, and `data` is what a store writes, cut to its size.

**Polling.** The references describe a graphics unit that is never busy. On real
hardware a program polls `FB_STATUS` until it is idle and executes more
instructions. To compare a trace, drop those polls: when a load of `0x40000004`
returns a value with bit 0 set, drop it and everything after it until the PC is
back at that load. What remains must match line by line, and its length is
`instructions`. `rvkit/golden.py` does this in `Recorder.step`, and the tests
check it for several speeds.

**Cycles.** The CPU completes one instruction per clock cycle, so with an idle
graphics unit the instruction counts below are the cycle counts. Waiting for
the graphics unit comes on top and depends mostly on the number of line pixels.

## 4. Overview

<!-- summary -->
| ROM | IMEM words | DMEM words | Stops at | Instructions | Lines | Line pixels | PC | Lit pixels | Screen FNV-1a 64 |
|---|---|---|---|---|---|---|---|---|---|
| `dl01_alu_loop` | 52 | 0 | ebreak | 52 | 0 | 0 | `000000cc` | 0 | `28c31cf8df2ec325` |
| `dl02_branch_fib` | 133 | 16 | ebreak | 853 | 0 | 0 | `000001e8` | 28 | `4c658ec08b26feb8` |
| `dl03_mem_bytes` | 64 | 0 | ebreak | 164 | 0 | 0 | `000000fc` | 0 | `28c31cf8df2ec325` |
| `dl04_gpu_lines` | 71 | 0 | ebreak | 71 | 8 | 488 | `00000118` | 478 | `c5091fbce88d09d6` |
| `dl05_prog_a` | 23 | 0 | ebreak | 23 | 2 | 256 | `00000058` | 256 | `7b3d5423590a8c25` |
| `dl05_prog_b` | 33 | 0 | ebreak | 45 | 4 | 256 | `00000080` | 252 | `3e78fd72ec17a0d5` |
| `selftest` | 683 | 9 | ebreak | 2,501 | 2 | 82 | `000000d8` | 81 | `9b30dc84bc4836fb` |
| `bouncing_cube` | 218 | 18 | frame 64 | 65,233 | 570 | 23,602 | `00000358` | 342 | `ff0010c241626953` |
| `teapot_fast` | 428 | 1502 | frame 32 | 71,566 | 6,676 | 82,512 | `00000108` | 1161 | `556013f590c21b3e` |
| `life` | 398 | 162 | frame 30 | 100,872 | 3,356 | 6,712 | `00000054` | 220 | `e3751388f443ef1d` |
| `teapot` | 306 | 834 | frame 24 | 858,086 | 13,949 | 218,218 | `000000d8` | 1142 | `0cf39f31d811c3ff` |
<!-- end -->

For the demos the screen is that of the last frame.

![The screens of dl02, dl04, dl05 A, dl05 B and selftest](firmware/gallery/ladder_frames.png)

## 5. The ladder

### dl01: register file, ALU, write back

52 instructions in a straight line, nothing but `OP` and `OP-IMM`. Almost every
instruction reads the result of the one before it. Part 1 uses each ALU
operation, part 2 keeps one register in a tight loop, part 3 folds x1 to x15 into
x16 to x31. A wrong result of any instruction changes the register dump. The
comment behind each instruction in the source is the value it writes.

The screen stays dark and DMEM unchanged: any difference there is a write that
should not have happened.

<!-- dl01_alu_loop -->
Halts after **52** instructions at PC `000000cc`. Registers:

| x+0 | x+1 | x+2 | x+3 |
|---|---|---|---|
| `zero` 00000000 | `ra` 00000555 | `sp` 00555000 | `gp` 00555555 |
| `tp` 55555555 | `t0` aaaaaaaa | `t1` 000007ff | `t2` ffffffff |
| `s0` aaaaaaab | `s1` 00000001 | `a0` 00000001 | `a1` 80000000 |
| `a2` 000007d0 | `a3` 00000fd5 | `a4` fd555555 | `a5` aaaaaaa8 |
| `a6` aaaaaffd | `a7` aafffffd | `s2` aaaaaaa8 | `s3` fffffffd |
| `s4` aaaaaaa7 | `s5` aaaaa2a8 | `s6` 55555d57 | `s7` 00000802 |
| `s8` 00000801 | `s9` 00001002 | `s10` 80001002 | `s11` 800017d2 |
| `t3` 80001807 | `t4` 82aac2b2 | `t5` 2d556d5a | `t6` 87ffc2a7 |

DMEM does not change.

SHA-256 of all 8 KiB of DMEM: `9f1dcbc35c350d6027f98be0f5c8b43b42ca52b7604459c0c42be3aa88913d47`

Screen: SHA-256 `e5a00aa9991ac8a5ee3109844d84a55583bd20572ad3ffcd42792f3c36b183ad`, FNV-1a `28c31cf8df2ec325`
<!-- end -->

### dl02: branches, calls, first pixels

`s1` and DMEM `+0x04` collect one bit per branch check and must be `FFFF`; the
first check is bit 15. DMEM `+0x10` to `+0x3C` holds fib(0) to fib(11), and `+0x00` a
checksum of them, `c = c * 33 ^ fib(n)`. On the screen, row 8 has sixteen dots,
one per branch check. Below it, row 16 + 8n has a dot at column 16 + fib(n).

<!-- dl02_branch_fib -->
Halts after **853** instructions at PC `000001e8`. Registers:

| x+0 | x+1 | x+2 | x+3 |
|---|---|---|---|
| `zero` 00000000 | `ra` 00000188 | `sp` 00000000 | `gp` 00000000 |
| `tp` 00000000 | `t0` 00000002 | `t1` 00016869 | `t2` 00000090 |
| `s0` 40000000 | `s1` 0000ffff | `a0` 00000059 | `a1` fffffffb |
| `a2` 00000005 | `a3` 00000000 | `a4` 00000000 | `a5` 00000000 |
| `a6` 00000000 | `a7` 00000000 | `s2` 0000000c | `s3` 10000040 |
| `s4` 000001ec | `s5` 76e40c58 | `s6` 00017010 | `s7` 00000000 |
| `s8` 00000000 | `s9` 00000000 | `s10` 00000000 | `s11` 00000000 |
| `t3` 00000000 | `t4` 00000000 | `t5` 00000000 | `t6` 00000000 |

DMEM words that change: `10000000` = `76e40c58`, `10000004` = `0000ffff`, `10000014` = `00000001`, `10000018` = `00000001`, `1000001c` = `00000002`, `10000020` = `00000003`, `10000024` = `00000005`, `10000028` = `00000008`, `1000002c` = `0000000d`, `10000030` = `00000015`, `10000034` = `00000022`, `10000038` = `00000037`, `1000003c` = `00000059`.

SHA-256 of all 8 KiB of DMEM: `bf56641e83fd7aef2cb59e0a4e649e6107c484bd4b6ae7ae03197de8de2b688e`

Screen: SHA-256 `a348e7db23dea3f9d4b9edb20b88863b91a02982110f7a49ea12b61a4c63b15d`, FNV-1a `4c658ec08b26feb8`
<!-- end -->

### dl03: bytes, halfwords, address lines

`t0`-`t2`, `a0`-`a6` and `s2`-`s4` hold one word read back in every size and
position, `s5`-`s11` the words after each partial store. `a7` and DMEM `+0x1C` are 1 if the first word, the
last word and the word at each power of two all kept their own value.

<!-- dl03_mem_bytes -->
Halts after **164** instructions at PC `000000fc`. Registers:

| x+0 | x+1 | x+2 | x+3 |
|---|---|---|---|
| `zero` 00000000 | `ra` 00000000 | `sp` 00000000 | `gp` 00000000 |
| `tp` 00000000 | `t0` 80ff7f01 | `t1` 00000001 | `t2` 0000007f |
| `s0` 10000000 | `s1` 10000014 | `a0` ffffffff | `a1` ffffff80 |
| `a2` 000000ff | `a3` 00000080 | `a4` 00007f01 | `a5` ffff80ff |
| `a6` 000080ff | `a7` 00000001 | `s2` 00007f01 | `s3` 00000001 |
| `s4` 0000007f | `s5` ffffff01 | `s6` ffff8001 | `s7` ff7f8001 |
| `s8` 007f8001 | `s9` ffff7f01 | `s10` 80ff7f01 | `s11` 80ff0000 |
| `t3` 00000000 | `t4` 00002000 | `t5` 10001000 | `t6` 00001ffc |

DMEM words that change: `10000000` = `80ff7f01`, `10000004` = `10000004`, `10000008` = `007f8001`, `10000010` = `80ff0000`, `1000001c` = `00000001`, `10000020` = `10000020`, `10000040` = `10000040`, `10000080` = `10000080`, `10000100` = `10000100`, `10000200` = `10000200`, `10000400` = `10000400`, `10000800` = `10000800`, `10001000` = `10001000`, `10001ffc` = `10001ffc`.

SHA-256 of all 8 KiB of DMEM: `e610175a74123e3e9b4a8e9a4263810496a40b8c35db026a55e2e21091fb17bf`

Screen: SHA-256 `e5a00aa9991ac8a5ee3109844d84a55583bd20572ad3ffcd42792f3c36b183ad`, FNV-1a `28c31cf8df2ec325`
<!-- end -->

### dl04: lines, sine, multiplier

71 instructions. Eight rays from (64, 64), one per octant, and a dot at (12, 33)
whose position comes from the sine table and the multiplier: `s2` = sin and
`s3` = cos of 150/256 turn, `s4` and `s5` those times 60 / 256, rounded down.

<!-- dl04_gpu_lines -->
Halts after **71** instructions at PC `00000118`. Registers:

| x+0 | x+1 | x+2 | x+3 |
|---|---|---|---|
| `zero` 00000000 | `ra` 00000000 | `sp` 00000000 | `gp` 00000000 |
| `tp` 00000000 | `t0` 00000002 | `t1` 0001210c | `t2` 00014040 |
| `s0` 40000000 | `s1` 01808000 | `a0` 00000000 | `a1` 00000000 |
| `a2` 00000000 | `a3` 00000000 | `a4` 00000000 | `a5` 00000000 |
| `a6` 00000000 | `a7` 00000000 | `s2` ffffff7c | `s3` ffffff24 |
| `s4` ffffffe1 | `s5` ffffffcc | `s6` 00000000 | `s7` 00000000 |
| `s8` 00000000 | `s9` 00000000 | `s10` 00000000 | `s11` 00000000 |
| `t3` 00000000 | `t4` 00000000 | `t5` 00000000 | `t6` 00000000 |

DMEM does not change.

SHA-256 of all 8 KiB of DMEM: `9f1dcbc35c350d6027f98be0f5c8b43b42ca52b7604459c0c42be3aa88913d47`

Screen: SHA-256 `f0b6022ba4e0f1f4b50bd6f42e6402d7d99d36c6b057fb5828dec15f45f7e157`, FNV-1a `c5091fbce88d09d6`
<!-- end -->

### dl05: two programs, one schematic

Flash A, run it, flash B into the same schematic, reset, run it. Neither program
has data, so only IMEM bulbs differ (`tests/test_flash.py` checks this block by
block on the previous 128×128×47 build). Both give the same result on whatever the
other one left behind. A draws a cross, B a square. Run A once more after B.

**A**

<!-- dl05_prog_a -->
Halts after **23** instructions at PC `00000058`. Registers:

| x+0 | x+1 | x+2 | x+3 |
|---|---|---|---|
| `zero` 00000000 | `ra` 00000000 | `sp` 00000000 | `gp` 00000000 |
| `tp` 00000000 | `t0` 00000002 | `t1` 00000000 | `t2` 7f00007f |
| `s0` 40000000 | `s1` 00000000 | `a0` 0000000a | `a1` 00000000 |
| `a2` 00000000 | `a3` 00000000 | `a4` 00000000 | `a5` 00000000 |
| `a6` 00000000 | `a7` 00000000 | `s2` 00000000 | `s3` 00000000 |
| `s4` 00000000 | `s5` 00000000 | `s6` 00000000 | `s7` 00000000 |
| `s8` 00000000 | `s9` 00000000 | `s10` 00000000 | `s11` 00000000 |
| `t3` 00000000 | `t4` 00000000 | `t5` 00000000 | `t6` 00000000 |

DMEM does not change.

SHA-256 of all 8 KiB of DMEM: `9f1dcbc35c350d6027f98be0f5c8b43b42ca52b7604459c0c42be3aa88913d47`

Screen: SHA-256 `03a2363c848aa9541b7b87029ce285bb6394de586310dc7afb8918818ba7c765`, FNV-1a `7b3d5423590a8c25`
<!-- end -->

**B**

<!-- dl05_prog_b -->
Halts after **45** instructions at PC `00000080`. Registers:

| x+0 | x+1 | x+2 | x+3 |
|---|---|---|---|
| `zero` 00000000 | `ra` 00000000 | `sp` 00000000 | `gp` 00000000 |
| `tp` 00000000 | `t0` 00000002 | `t1` 00000000 | `t2` 9e5f9e20 |
| `s0` 40000000 | `s1` 00000000 | `a0` 0000000b | `a1` 00000000 |
| `a2` 00000000 | `a3` 00000000 | `a4` 00000000 | `a5` 00000000 |
| `a6` 00000000 | `a7` 00000000 | `s2` 00000000 | `s3` 00000000 |
| `s4` 00000000 | `s5` 00000000 | `s6` 00000000 | `s7` 00000000 |
| `s8` 00000000 | `s9` 00000000 | `s10` 00000000 | `s11` 00000000 |
| `t3` 5f9e209e | `t4` 3f003f00 | `t5` 003f003f | `t6` 00000000 |

DMEM does not change.

SHA-256 of all 8 KiB of DMEM: `9f1dcbc35c350d6027f98be0f5c8b43b42ca52b7604459c0c42be3aa88913d47`

Screen: SHA-256 `ce85f02965e45899adbb3e8e0ab6f24407599585a2613ac66cd52945fe6ccaf0`, FNV-1a `3e78fd72ec17a0d5`
<!-- end -->

### selftest

Draws a check mark, or a cross with the number of the failed test as binary dots
below it. DMEM word 0 is 0, or that number. `roms/selftest.lst` shows which test
has which number.

<!-- selftest -->
Halts after **2501** instructions at PC `000000d8`. Registers:

| x+0 | x+1 | x+2 | x+3 |
|---|---|---|---|
| `zero` 00000000 | `ra` 000008ec | `sp` 10002000 | `gp` 00000000 |
| `tp` 00000000 | `t0` 00000002 | `t1` 00016e5c | `t2` 00018080 |
| `s0` 40000000 | `s1` 10000008 | `a0` 00000037 | `a1` 00000000 |
| `a2` 00000000 | `a3` 00000000 | `a4` 00000000 | `a5` 00000000 |
| `a6` 00000000 | `a7` 00000000 | `s2` 1000001c | `s3` 00000000 |
| `s4` 00000000 | `s5` 00000000 | `s6` 00000000 | `s7` 00000000 |
| `s8` 00000000 | `s9` 00000000 | `s10` 00000000 | `s11` 00000000 |
| `t3` 00018080 | `t4` 00000000 | `t5` 00000000 | `t6` 00000000 |

DMEM words that change: `10000000` = `00000000`, `1000000c` = `78ffffff`, `10001f94` = `00000a88`, `10001f98` = `00000003`, `10001f9c` = `10000008`, `10001fa0` = `00000a88`, `10001fa4` = `00000003`, `10001fa8` = `00000022`, `10001fac` = `00000a88`, `10001fb0` = `00000003`, `10001fb4` = `0000000d`, `10001fb8` = `00000a88`, `10001fbc` = `00000003`, `10001fc0` = `00000005`, `10001fc4` = `00000a94`, `10001fc8` = `00000004`, `10001fcc` = `00000002`, `10001fd0` = `00000a94`, `10001fd4` = `00000006`, `10001fd8` = `00000005`, `10001fdc` = `00000a94`, `10001fe0` = `00000008`, `10001fe4` = `0000000d`, `10001fe8` = `00000a94`, `10001fec` = `0000000a`, `10001ff0` = `00000022`, `10001ff4` = `000008ec`, `10001ffc` = `10000008`.

SHA-256 of all 8 KiB of DMEM: `7664d3686f2a4bac838d52c4bd33db3774ea2985ea0c59c8f59ca55d3692fc79`

Screen: SHA-256 `cc16b73fdb341ff091c07e00a5489da82699c36e6d2610883e40b01bcf2c7857`, FNV-1a `9b30dc84bc4836fb`
<!-- end -->

## 6. The demos

"Instructions" is from one swap to the next; frame 0 includes the start of the
program. All four run forever.

### bouncing_cube

Loops after 64 frames.

![](firmware/gallery/bouncing_cube_frames.png)

<!-- bouncing_cube -->
| Frame | Instructions | In total | Lit pixels | Screen FNV-1a 64 |
|---|---|---|---|---|
| 0 | 959 | 959 | 306 | `f226ab3d5f0d605e` |
| 1 | 962 | 1,921 | 342 | `684b9e5e206a7bb3` |
| 2 | 1,020 | 2,941 | 371 | `68e3dcef217577c5` |
| 3 | 1,059 | 4,000 | 395 | `a9604e0ba681f900` |
| 4 | 1,059 | 5,059 | 398 | `277c610389d213a9` |
| 5 | 1,059 | 6,118 | 395 | `88710d1c1d4f82f8` |
| 6 | 1,059 | 7,177 | 396 | `160b3d1150298dce` |
| 7 | 1,020 | 8,197 | 351 | `30c547d4b88562f2` |
| 8 | 1,020 | 9,217 | 358 | `fdc6842040808c48` |
| 9 | 1,020 | 10,237 | 352 | `79f92846bf0c4ae9` |
| 10 | 1,020 | 11,257 | 342 | `0e518cb451006c53` |
| 11 | 1,059 | 12,316 | 350 | `053bc02168256974` |
| 12 | 1,059 | 13,375 | 337 | `e6454c0d4088f74d` |
| 13 | 962 | 14,337 | 301 | `e48e7362f61aad2f` |
| 14 | 962 | 15,299 | 325 | `8231da01ee04fb81` |
| 15 | 962 | 16,261 | 341 | `35ea34b37f583062` |
| 16 | 962 | 17,223 | 306 | `a891114033adf85d` |
| 17 | 962 | 18,185 | 341 | `342a878bd02f67e4` |
| 18 | 962 | 19,147 | 325 | `d8ad2e07567d8d92` |
| 19 | 1,020 | 20,167 | 308 | `7f50609b28887ab2` |
| 20 | 1,059 | 21,226 | 337 | `2dfbca52b6bab358` |
| 21 | 1,059 | 22,285 | 350 | `95f60e7f5efd8ebe` |
| 22 | 1,020 | 23,305 | 342 | `8d77d05705ef8f16` |
| 23 | 1,020 | 24,325 | 353 | `41bc0945aab40cd9` |
| 24 | 1,020 | 25,345 | 358 | `0bb4579ff2f0cec1` |
| 25 | 1,020 | 26,365 | 352 | `188d261f39fc03fa` |
| 26 | 1,059 | 27,424 | 397 | `d13fc488856ef95d` |
| 27 | 1,059 | 28,483 | 395 | `b69b8bc288d27cf4` |
| 28 | 1,059 | 29,542 | 398 | `f5653aa88ac8fc82` |
| 29 | 1,059 | 30,601 | 396 | `2b8c839e5bff72e5` |
| 30 | 1,020 | 31,621 | 371 | `3cf37810b13cf34c` |
| 31 | 962 | 32,583 | 342 | `6bb786c422dfe7ab` |
| 32 | 964 | 33,547 | 306 | `b5977b575e98da00` |
| 33 | 964 | 34,511 | 342 | `44052f3bafe0bbb7` |
| 34 | 1,022 | 35,533 | 371 | `e73c8bcaa7d3cfdd` |
| 35 | 1,061 | 36,594 | 397 | `d59eb82853d13656` |
| 36 | 1,061 | 37,655 | 398 | `b92105f532c9743b` |
| 37 | 1,061 | 38,716 | 395 | `722fb052f4c6d634` |
| 38 | 1,061 | 39,777 | 397 | `9ec134e7b8e07fd3` |
| 39 | 1,022 | 40,799 | 351 | `a67bae7d0ed72e17` |
| 40 | 1,022 | 41,821 | 358 | `0bb4579ff2f0cec1` |
| 41 | 1,022 | 42,843 | 352 | `6c2d2d7f171ad7e7` |
| 42 | 1,022 | 43,865 | 342 | `4e02f061b5825746` |
| 43 | 1,061 | 44,926 | 357 | `4d3fffa2cf7c5452` |
| 44 | 1,061 | 45,987 | 337 | `89373d658a7ca128` |
| 45 | 1,022 | 47,009 | 308 | `c991245923abc9da` |
| 46 | 964 | 47,973 | 325 | `b5bfd29ffd4256a6` |
| 47 | 964 | 48,937 | 341 | `9fbf2acf133d3aa8` |
| 48 | 964 | 49,901 | 306 | `a891114033adf85d` |
| 49 | 964 | 50,865 | 341 | `6e0bdfa265920b5e` |
| 50 | 964 | 51,829 | 325 | `ad1fece0c16bdbd1` |
| 51 | 964 | 52,793 | 300 | `c3e05e704adfc0fd` |
| 52 | 1,061 | 53,854 | 337 | `311b471303a37035` |
| 53 | 1,061 | 54,915 | 353 | `f9768068bd04b518` |
| 54 | 1,022 | 55,937 | 342 | `0fefc6ee6bb7398a` |
| 55 | 1,022 | 56,959 | 352 | `3a1cadebc7c1a890` |
| 56 | 1,022 | 57,981 | 358 | `fdc6842040808c48` |
| 57 | 1,022 | 59,003 | 351 | `225ae661f9144e32` |
| 58 | 1,061 | 60,064 | 396 | `5aa130ff0f6470d2` |
| 59 | 1,061 | 61,125 | 395 | `baa8b4ead231b85c` |
| 60 | 1,061 | 62,186 | 398 | `9a7371477a727f05` |
| 61 | 1,061 | 63,247 | 395 | `b8f5fa42dcd8820f` |
| 62 | 1,022 | 64,269 | 371 | `c013dc7326988caf` |
| 63 | 964 | 65,233 | 342 | `ff0010c241626953` |
<!-- end -->

### teapot_fast

The teapot to run on simulated redstone: under 2,500 instructions in every frame,
16 times fewer than `teapot`. It turns and projects its vertices itself, but
takes from tables which edges are visible and which area to blank. It never writes
to DMEM. Loops after 32 frames.

![](firmware/gallery/teapot_fast_frames.png)

<!-- teapot_fast -->
| Frame | Instructions | In total | Lit pixels | Screen FNV-1a 64 |
|---|---|---|---|---|
| 0 | 2,404 | 2,404 | 1149 | `6d6a69925ee45904` |
| 1 | 2,402 | 4,806 | 1153 | `92b7de1f237032a3` |
| 2 | 2,413 | 7,219 | 1155 | `e163be2c2b0d9ebf` |
| 3 | 2,385 | 9,604 | 1124 | `4725ac2f47fcbee8` |
| 4 | 2,360 | 11,964 | 1069 | `dc088da476be35e5` |
| 5 | 2,156 | 14,120 | 1029 | `a6c25d4eaa8bac4d` |
| 6 | 1,989 | 16,109 | 1013 | `acc8f79b6ced091f` |
| 7 | 1,965 | 18,074 | 990 | `32abfc46746916fd` |
| 8 | 1,742 | 19,816 | 975 | `25e41af189c9f61b` |
| 9 | 1,965 | 21,781 | 984 | `10e81eb8674f194c` |
| 10 | 1,989 | 23,770 | 1009 | `5fbe98a615d97545` |
| 11 | 2,160 | 25,930 | 1030 | `d00ba769bab7fff0` |
| 12 | 2,356 | 28,286 | 1062 | `ad9512dc56d99349` |
| 13 | 2,381 | 30,667 | 1120 | `02e6603eab4ec0bb` |
| 14 | 2,421 | 33,088 | 1155 | `03bb79fcec09f062` |
| 15 | 2,406 | 35,494 | 1152 | `9775806f65b9e655` |
| 16 | 2,323 | 37,817 | 1150 | `a0229dc953d5e454` |
| 17 | 2,316 | 40,133 | 1162 | `c254db0a6037435a` |
| 18 | 2,354 | 42,487 | 1156 | `2e8b97d016b5908d` |
| 19 | 2,338 | 44,825 | 1129 | `f603267b6ec64b99` |
| 20 | 2,345 | 47,170 | 1070 | `810637fd6b90ad44` |
| 21 | 2,161 | 49,331 | 1060 | `6952f8c7e8e23bdf` |
| 22 | 2,168 | 51,499 | 1042 | `1bea449cadadae9d` |
| 23 | 2,145 | 53,644 | 999 | `69419074de5a9c59` |
| 24 | 2,088 | 55,732 | 938 | `4d3770832c885f4f` |
| 25 | 2,145 | 57,877 | 997 | `692aef70fd0e51ee` |
| 26 | 2,164 | 60,041 | 1041 | `8fd499e6df885619` |
| 27 | 2,168 | 62,209 | 1062 | `7eb06af04ed5a50f` |
| 28 | 2,349 | 64,558 | 1064 | `492e2adcde77ef0c` |
| 29 | 2,338 | 66,896 | 1128 | `b3bd7858613b2f2b` |
| 30 | 2,354 | 69,250 | 1155 | `7256671390eac838` |
| 31 | 2,316 | 71,566 | 1161 | `556013f590c21b3e` |
<!-- end -->

### life

A Gosper glider gun firing at an eater, one generation per frame. The start-up
leaves no debris, and the pattern settles into a loop of 30 generations later on.

![](firmware/gallery/life_frames.png)

<!-- life -->
| Frame | Instructions | In total | Lit pixels | Screen FNV-1a 64 |
|---|---|---|---|---|
| 0 | 1,304 | 1,304 | 172 | `7508226202ff8d01` |
| 1 | 3,202 | 4,506 | 184 | `45d25a429009c715` |
| 2 | 3,274 | 7,780 | 200 | `a35bb2da887a183d` |
| 3 | 3,367 | 11,147 | 220 | `17bd1db87b82c285` |
| 4 | 3,421 | 14,568 | 232 | `59a86b9003dda2ad` |
| 5 | 3,299 | 17,867 | 204 | `94251bbec6e37d21` |
| 6 | 3,427 | 21,294 | 232 | `207e60fac76ca495` |
| 7 | 3,379 | 24,673 | 220 | `249bb6ef2dffc97d` |
| 8 | 3,613 | 28,286 | 272 | `c9688b1cd726e83d` |
| 9 | 3,271 | 31,557 | 196 | `e9451befca26ca99` |
| 10 | 3,379 | 34,936 | 220 | `1af013ff1701b93d` |
| 11 | 3,415 | 38,351 | 228 | `e89b0e0768a7b19d` |
| 12 | 3,487 | 41,838 | 244 | `cb59c46b0b04aa4d` |
| 13 | 3,501 | 45,339 | 248 | `c6903e63a917b94d` |
| 14 | 3,519 | 48,858 | 252 | `9ec05ae4e9f524c9` |
| 15 | 3,267 | 52,125 | 196 | `f7792b8ad2e00375` |
| 16 | 3,303 | 55,428 | 204 | `59557727610c3c55` |
| 17 | 3,357 | 58,785 | 216 | `b7544f796d8d4f25` |
| 18 | 3,465 | 62,250 | 240 | `3f4e4c640357797d` |
| 19 | 3,483 | 65,733 | 244 | `1813e8e1a1b24f39` |
| 20 | 3,485 | 69,218 | 244 | `dddeef4fd2b7fd09` |
| 21 | 3,547 | 72,765 | 244 | `835cf3eaf4ab75b5` |
| 22 | 3,457 | 76,222 | 224 | `87cade5a107b83e5` |
| 23 | 3,655 | 79,877 | 268 | `bda6947959427b35` |
| 24 | 3,353 | 83,230 | 200 | `54954f8f32651c31` |
| 25 | 3,539 | 86,769 | 228 | `8e2f10b9c12e3311` |
| 26 | 3,488 | 90,257 | 216 | `e81b97483fde0951` |
| 27 | 3,491 | 93,748 | 216 | `ee560bd169301f01` |
| 28 | 3,549 | 97,297 | 228 | `4be24b9c300c6da5` |
| 29 | 3,575 | 100,872 | 220 | `e3751388f443ef1d` |
<!-- end -->

### teapot

The full painter's algorithm: every visibility is computed. Loops after 24 frames.

![](firmware/gallery/teapot_frames.png)

<!-- teapot -->
| Frame | Instructions | In total | Lit pixels | Screen FNV-1a 64 |
|---|---|---|---|---|
| 0 | 38,452 | 38,452 | 1166 | `aa32e1411351158d` |
| 1 | 35,703 | 74,155 | 1157 | `4b57b6e2db8acbe9` |
| 2 | 36,536 | 110,691 | 1124 | `6d18e0e5020d9676` |
| 3 | 36,074 | 146,765 | 1049 | `d458eee319074190` |
| 4 | 36,161 | 182,926 | 1006 | `a76c6a19a51ca5d7` |
| 5 | 36,345 | 219,271 | 971 | `8e762dc7d53ff5b5` |
| 6 | 34,984 | 254,255 | 946 | `f355e2f61be1a058` |
| 7 | 36,125 | 290,380 | 972 | `56d61e0d62995393` |
| 8 | 36,165 | 326,545 | 1000 | `53936807a5dbefb5` |
| 9 | 35,790 | 362,335 | 1049 | `14b4423ab176fafa` |
| 10 | 36,048 | 398,383 | 1123 | `8405c601cb4c2e71` |
| 11 | 35,904 | 434,287 | 1151 | `0b6d39b6c429d26d` |
| 12 | 36,079 | 470,366 | 1159 | `774508c9243a78cf` |
| 13 | 35,384 | 505,750 | 1144 | `8c5a39cd3b3681c6` |
| 14 | 36,027 | 541,777 | 1123 | `8efc41cc184a6eec` |
| 15 | 35,599 | 577,376 | 1057 | `8f0047e74d226afa` |
| 16 | 35,605 | 612,981 | 1033 | `fdb2d2a3c8589ace` |
| 17 | 35,383 | 648,364 | 994 | `508d9584987ccabe` |
| 18 | 32,881 | 681,245 | 895 | `e5e5d49d7ee46374` |
| 19 | 35,149 | 716,394 | 989 | `f06b43c500c220ff` |
| 20 | 35,538 | 751,932 | 1034 | `db21777426e09598` |
| 21 | 35,263 | 787,195 | 1060 | `37c1ef04829c02cc` |
| 22 | 35,398 | 822,593 | 1121 | `2da819085de167f9` |
| 23 | 35,493 | 858,086 | 1142 | `0cf39f31d811c3ff` |
<!-- end -->
