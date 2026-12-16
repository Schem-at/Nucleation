//! Part 1 + Part 2 physical verification:
//! 1. RV32IM interpreter executing Clang-compiled `examples/riscv/c/mandelbrot32.bin`
//!    (<= 256 words, < 25,000 cycles), printing the 32x32 ASCII Mandelbrot fractal
//!    streamed right-to-left to MMIO word address 0x100.
//! 2. Procedural MMIO wrapper `Tile` around `ShiftDisplay::new(32, 32)` accepting
//!    CPU `wdata[32]` at `y = 2*bit`, `mmio_we[1]`, and `clk[1]`, gating the
//!    display clock on `(mmio_we & clk)` with vertical bit-reversal (`wdata[0]`
//!    at `y=0` -> top row 0 at `y=62`) and verified in `mc-tick` across all
//!    64x64 = 4,096 redstone lamps via `ShiftDisplay::pixel(col, row)`.

use nucleation_hdl::{
    hardware::Point,
    pla::{repeater, DUST, LEVER_OFF},
    HdlError, ShiftDisplay, Tile,
};

const GLASS: &str = "minecraft:glass";
const FLOOR: &str = "minecraft:light_gray_concrete";
const SOLID: &str = "minecraft:orange_concrete";

const X_IN: i32 = -86;
const X_OUT: i32 = -3;

// ============================================================================
// Part 1: Minimal RV32IM interpreter for mandelbrot32.bin
// ============================================================================

struct Rv32imResult {
    words: usize,
    cycles: u64,
    mmio_writes: Vec<u32>,
}

fn load_mandelbrot32_bin() -> Vec<u32> {
    let path = format!(
        "{}/examples/riscv/c/mandelbrot32.bin",
        env!("CARGO_MANIFEST_DIR")
    );
    let bytes = std::fs::read(&path)
        .unwrap_or_else(|e| panic!("failed to read {path}: {e} (run examples/riscv/c/build32.sh)"));
    assert!(bytes.len() % 4 == 0, "binary length not multiple of 4");
    bytes
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

fn sign_ext(val: u32, bits: u32) -> i32 {
    let shift = 32 - bits;
    ((val << shift) as i32) >> shift
}

fn run_rv32im(rom: &[u32], max_cycles: u64) -> Rv32imResult {
    let mut regs = [0u32; 32];
    let mut ram = [0u8; 256];
    let mut pc: u32 = 0;
    let mut cycles: u64 = 0;
    let mut mmio_writes = Vec::new();

    loop {
        assert!(cycles < max_cycles, "RV32IM exceeded {max_cycles} cycles");
        let idx = (pc / 4) as usize;
        assert!(idx < rom.len(), "PC out of ROM bounds: 0x{pc:x}");
        let insn = rom[idx];
        cycles += 1;

        let opcode = insn & 0x7f;
        let rd = ((insn >> 7) & 0x1f) as usize;
        let funct3 = (insn >> 12) & 0x7;
        let rs1 = ((insn >> 15) & 0x1f) as usize;
        let rs2 = ((insn >> 20) & 0x1f) as usize;
        let funct7 = (insn >> 25) & 0x7f;

        let mut next_pc = pc.wrapping_add(4);

        match opcode {
            // LUI
            0x37 => {
                regs[rd] = insn & 0xffff_f000;
            }
            // AUIPC
            0x17 => {
                regs[rd] = pc.wrapping_add(insn & 0xffff_f000);
            }
            // JAL
            0x6f => {
                let imm = (((insn >> 31) & 1) << 20)
                    | (((insn >> 21) & 0x3ff) << 1)
                    | (((insn >> 20) & 1) << 11)
                    | (((insn >> 12) & 0xff) << 12);
                let off = sign_ext(imm, 21) as u32;
                regs[rd] = next_pc;
                next_pc = pc.wrapping_add(off);
            }
            // JALR
            0x67 => {
                let imm = sign_ext(insn >> 20, 12) as u32;
                let target = regs[rs1].wrapping_add(imm) & !1;
                regs[rd] = next_pc;
                next_pc = target;
            }
            // BRANCH
            0x63 => {
                let imm = (((insn >> 31) & 1) << 12)
                    | (((insn >> 25) & 0x3f) << 5)
                    | (((insn >> 8) & 0xf) << 1)
                    | (((insn >> 7) & 1) << 11);
                let off = sign_ext(imm, 13) as u32;
                let a = regs[rs1];
                let b = regs[rs2];
                let taken = match funct3 {
                    0 => a == b,
                    1 => a != b,
                    4 => (a as i32) < (b as i32),
                    5 => (a as i32) >= (b as i32),
                    6 => a < b,
                    7 => a >= b,
                    _ => panic!("unknown branch funct3={funct3}"),
                };
                if taken {
                    next_pc = pc.wrapping_add(off);
                }
            }
            // LOAD
            0x03 => {
                let imm = sign_ext(insn >> 20, 12) as u32;
                let addr = regs[rs1].wrapping_add(imm) as usize;
                assert!(addr + 4 <= ram.len(), "load out of RAM: 0x{addr:x}");
                regs[rd] = match funct3 {
                    0 => (ram[addr] as i8) as i32 as u32,
                    1 => i16::from_le_bytes([ram[addr], ram[addr + 1]]) as i32 as u32,
                    2 => u32::from_le_bytes([ram[addr], ram[addr + 1], ram[addr + 2], ram[addr + 3]]),
                    4 => ram[addr] as u32,
                    5 => u16::from_le_bytes([ram[addr], ram[addr + 1]]) as u32,
                    _ => panic!("unknown load funct3={funct3}"),
                };
            }
            // STORE
            0x23 => {
                let imm = (((insn >> 25) & 0x7f) << 5) | ((insn >> 7) & 0x1f);
                let off = sign_ext(imm, 12) as u32;
                let addr = regs[rs1].wrapping_add(off);
                let val = regs[rs2];
                if addr == 0x100 {
                    assert_eq!(funct3, 2, "MMIO 0x100 requires sw");
                    mmio_writes.push(val);
                } else {
                    let a = addr as usize;
                    match funct3 {
                        0 => {
                            ram[a] = val as u8;
                        }
                        1 => {
                            let b = (val as u16).to_le_bytes();
                            ram[a..a + 2].copy_from_slice(&b);
                        }
                        2 => {
                            let b = val.to_le_bytes();
                            ram[a..a + 4].copy_from_slice(&b);
                        }
                        _ => panic!("unknown store funct3={funct3}"),
                    }
                }
            }
            // OP-IMM
            0x13 => {
                let imm = sign_ext(insn >> 20, 12) as u32;
                let shamt = (insn >> 20) & 0x1f;
                let a = regs[rs1];
                regs[rd] = match funct3 {
                    0 => a.wrapping_add(imm),
                    1 => a << shamt,
                    2 => u32::from((a as i32) < (imm as i32)),
                    3 => u32::from(a < imm),
                    4 => a ^ imm,
                    5 => {
                        if funct7 == 0x20 {
                            ((a as i32) >> shamt) as u32
                        } else {
                            a >> shamt
                        }
                    }
                    6 => a | imm,
                    7 => a & imm,
                    _ => unreachable!(),
                };
            }
            // OP (RV32I + M-extension)
            0x33 => {
                let a = regs[rs1];
                let b = regs[rs2];
                regs[rd] = if funct7 == 0x01 {
                    match funct3 {
                        0 => a.wrapping_mul(b),
                        1 => (((a as i32) as i64 * (b as i32) as i64) >> 32) as u32,
                        2 => (((a as i32) as i64 * (b as u64) as i64) >> 32) as u32,
                        3 => (((a as u64) * (b as u64)) >> 32) as u32,
                        _ => panic!("unsupported M-ext funct3={funct3}"),
                    }
                } else {
                    match (funct3, funct7) {
                        (0, 0x00) => a.wrapping_add(b),
                        (0, 0x20) => a.wrapping_sub(b),
                        (1, 0x00) => a << (b & 0x1f),
                        (2, 0x00) => u32::from((a as i32) < (b as i32)),
                        (3, 0x00) => u32::from(a < b),
                        (4, 0x00) => a ^ b,
                        (5, 0x00) => a >> (b & 0x1f),
                        (5, 0x20) => ((a as i32) >> (b & 0x1f)) as u32,
                        (6, 0x00) => a | b,
                        (7, 0x00) => a & b,
                        _ => panic!("unknown OP funct3={funct3} funct7=0x{funct7:x}"),
                    }
                };
            }
            // SYSTEM (ECALL / EBREAK)
            0x73 => {
                assert_eq!(insn, 0x0000_0073, "expected ecall halt, got 0x{insn:08x}");
                break;
            }
            _ => panic!("unsupported opcode 0x{opcode:02x} at pc=0x{pc:x} (insn=0x{insn:08x})"),
        }

        regs[0] = 0;
        pc = next_pc;
    }

    Rv32imResult {
        words: rom.len(),
        cycles,
        mmio_writes,
    }
}

fn print_ascii_fractal(columns_left_to_right: &[u32; 32]) {
    println!("=== 32x32 RV32IM Mandelbrot Fractal ===");
    for row in 0..32 {
        let mut line = String::with_capacity(64);
        for &col_word in columns_left_to_right {
            let lit = (col_word >> row) & 1 != 0;
            line.push_str(if lit { "##" } else { "  " });
        }
        println!("|{line}|");
    }
    println!("=======================================");
}

// ============================================================================
// Part 2: Procedural MMIO Wrapper Tile around ShiftDisplay::new(32, 32)
// ============================================================================

struct Builder(Tile);

impl Builder {
    fn put(&mut self, p: Point, s: &str) -> Result<(), HdlError> {
        if let Some(prev) = self.0.build.cells.insert(p, s.to_owned()) {
            return Err(HdlError::Layout(format!(
                "mmio display collision at {p:?}: {prev} vs {s}"
            )));
        }
        Ok(())
    }

    fn on_glass(&mut self, (x, y, z): Point, s: &str) -> Result<(), HdlError> {
        self.put((x, y - 1, z), GLASS)?;
        self.put((x, y, z), s)
    }

    fn on_floor(&mut self, (x, y, z): Point, s: &str) -> Result<(), HdlError> {
        self.put((x, y - 1, z), FLOOR)?;
        self.put((x, y, z), s)
    }

    fn replace_lever(&mut self, p: Point, s: &str) -> Result<(), HdlError> {
        let prev = self
            .0
            .build
            .cells
            .remove(&p)
            .ok_or_else(|| HdlError::Layout(format!("missing lever at {p:?}")))?;
        if !prev.starts_with("minecraft:lever") {
            return Err(HdlError::Layout(format!(
                "expected lever at {p:?}, found {prev}"
            )));
        }
        self.put(p, s)
    }
}

/// Build the procedural MMIO wrapper `Tile` around `ShiftDisplay::new(32, 32)`.
///
/// Exposed input ports:
/// - `wdata[0..32]` at `(X_IN, 2 * bit, 0)` (matches CPU vertical bus `y = 2*bit`)
/// - `mmio_we[0]`   at `(X_IN, 0, 4)`
/// - `clk[0]`       at `(X_IN, 0, 6)`
///
/// Exposed output ports:
/// - `dark0`..`dark31` forwarded from `ShiftDisplay::new(32, 32)`.
///
/// The `ShiftDisplay(32, 32)` sits at origin `(0, 0, 0)`, so `ShiftDisplay::new(32, 32).pixel(col, row)`
/// directly indexes the 64x64 redstone lamp face at `z = 8` with zero offset.
fn build_mmio_display_tile() -> Result<Tile, HdlError> {
    let disp_hw = ShiftDisplay::new(32, 32).build()?;
    let disp_tile = disp_hw.tile()?;

    let mut b = Builder(Tile::default());
    // Embed ShiftDisplay(32, 32) at origin (0, 0, 0) so pixel(col, row) coordinates match directly.
    b.0.place("disp", &disp_tile, (0, 0, 0))?;

    // Forward dark0..dark31 outputs under unprefixed names as well.
    for col in 0..32 {
        let key = format!("dark{col}");
        let pts = b.0.outputs.remove(&format!("disp.{key}")).unwrap();
        b.0.outputs.insert(key, pts);
    }

    // Remove ShiftDisplay's internal input entries — wrapper exposes wdata, mmio_we, clk.
    let disp_data = b.0.inputs.remove("disp.data").unwrap();
    let disp_clk = b.0.inputs.remove("disp.clk").unwrap()[0];
    assert_eq!(disp_data.len(), 32);
    assert_eq!(disp_clk, (66, 0, 7));

    // ------------------------------------------------------------------------
    // 1. 32-bit vertical bit-reversal bus:
    //    CPU wdata[bit] at (X_IN, 2*bit, 0) -> ShiftDisplay.data[bit] at (-1, 2*(31-bit), 0)
    //    Each bit uses its own Z-plane z_lane = -6 - 2*bit (2-block pitch -> zero crosstalk).
    // ------------------------------------------------------------------------
    let mut wdata_pins = Vec::with_capacity(32);
    for bit in 0..32usize {
        let y_src = 2 * bit as i32;
        let y_dst = 2 * (31 - bit) as i32;
        let z_lane = -6 - 2 * bit as i32;
        assert_eq!(disp_data[bit], (-1, y_dst, 0));

        // Input lever at (X_IN, y_src, 0)
        b.on_glass((X_IN, y_src, 0), LEVER_OFF)?;
        wdata_pins.push((X_IN, y_src, 0));

        // Segment 1: Horizontal run along -Z on glass at x = X_IN, y = y_src
        // from z = -1 down to z = z_lane.
        let mut step = 0i32;
        for z in (z_lane..0).rev() {
            step += 1;
            if step % 13 == 0 && z > z_lane {
                b.on_glass((X_IN, y_src, z), &repeater("south"))?;
            } else {
                b.on_glass((X_IN, y_src, z), DUST)?;
            }
        }

        // Segment 2: Turn +X into dedicated Z-plane z = z_lane.
        // Diode repeater at (X_IN + 1, y_src, z_lane) refreshes to power 15.
        b.on_floor((X_IN + 1, y_src, z_lane), &repeater("west"))?;
        let mut cx = X_IN + 2;
        let mut cy = y_src;
        b.on_floor((cx, cy, z_lane), DUST)?;
        let mut run = 1i32;

        // Ascend or descend at 45 deg along +X until cy == y_dst, inserting
        // flat repeater landings every 11 steps; then run flat to X_OUT - 2.
        while cx < X_OUT - 2 {
            let dy = (y_dst - cy).signum();
            if run >= 11 && cx + 2 <= X_OUT - 2 {
                // Flat repeater landing at current height cy.
                cx += 1;
                b.on_floor((cx, cy, z_lane), &repeater("west"))?;
                cx += 1;
                b.on_floor((cx, cy, z_lane), DUST)?;
                run = 1;
            } else {
                cx += 1;
                cy += dy;
                b.on_floor((cx, cy, z_lane), DUST)?;
                run += 1;
            }
        }
        assert_eq!(
            cy, y_dst,
            "bit {bit} did not finish level shift before X_OUT-2 (cy={cy}, y_dst={y_dst})"
        );
        assert!(run <= 14, "bit {bit} exceeded dust strength (run={run})");

        // Final repeater at (X_OUT - 1, y_dst, z_lane) drives exit bus at power 15.
        b.on_floor((X_OUT - 1, y_dst, z_lane), &repeater("west"))?;

        // Segment 3: Horizontal run along +Z on glass at x = X_OUT, y = y_dst
        // from z = z_lane up to z = 0.
        b.on_glass((X_OUT, y_dst, z_lane), DUST)?;
        let mut exit_step = 0i32;
        for z in (z_lane + 1)..=0 {
            exit_step += 1;
            if exit_step % 13 == 0 && z < 0 {
                b.on_glass((X_OUT, y_dst, z), &repeater("north"))?;
            } else {
                b.on_glass((X_OUT, y_dst, z), DUST)?;
            }
        }

        // Connect into ShiftDisplay's column-0 data port at (-1, y_dst, 0).
        // CRITICAL VANILLA PHYSICS: NEVER place a repeater directly at (-1, y_dst, 0)
        // facing into (0, y_dst, 0)! In vanilla Minecraft (`DiodeBlock.shouldPrioritize`),
        // a diode directly behind col-0 promotes col-0 to `TickPriority::ExtremelyHigh`,
        // causing col-0 (0->1) to outrank col-1 (1->0, `VeryHigh`) on the same tick and
        // clobber `1 -> 0 -> 1` single-zero gaps. Driving (-1, y_dst, 0) as DUST from a
        // repeater at (-2, y_dst, 0) keeps col-0 at normal priority (`High`/`VeryHigh`),
        // matching ShiftDisplay's native lever contact!
        b.on_glass((-2, y_dst, 0), &repeater("west"))?;
        b.replace_lever((-1, y_dst, 0), DUST)?;
    }
    b.0.inputs.insert("wdata".into(), wdata_pins);

    // ------------------------------------------------------------------------
    // 2. Clock gate: clk_gated = mmio_we & clk (De Morgan NOR-of-inverts),
    //    routed underneath ShiftDisplay at y = -4, z = 5 so the 64x64 lamp
    //    face at z = 8 remains 100% unobstructed, climbing up at x = 66,
    //    z = 12..8 into ShiftDisplay's clk contact at (66, 0, 7).
    // ------------------------------------------------------------------------
    let mmio_we_pin = (X_IN, 0, 4);
    let clk_pin = (X_IN, 0, 6);
    b.on_glass(mmio_we_pin, LEVER_OFF)?;
    b.on_glass(clk_pin, LEVER_OFF)?;
    b.0.inputs.insert("mmio_we".into(), vec![mmio_we_pin]);
    b.0.inputs.insert("clk".into(), vec![clk_pin]);

    // Input repeaters -> solid inverter bases -> wall torches (~mmio_we, ~clk)
    b.on_floor((X_IN + 1, 0, 4), &repeater("west"))?;
    b.on_floor((X_IN + 1, 0, 6), &repeater("west"))?;
    b.put((X_IN + 2, 0, 4), SOLID)?;
    b.put((X_IN + 2, 0, 6), SOLID)?;
    b.put(
        (X_IN + 3, 0, 4),
        "minecraft:redstone_wall_torch[facing=east,lit=true]",
    )?;
    b.put(
        (X_IN + 3, 0, 6),
        "minecraft:redstone_wall_torch[facing=east,lit=true]",
    )?;
    // Wire-OR (~mmio_we | ~clk) at X_IN + 4, z = 4..=6
    for z in 4..=6 {
        b.on_floor((X_IN + 4, 0, z), DUST)?;
    }
    // Output inverter: repeater -> solid block -> wall torch (= mmio_we & clk)
    b.on_floor(
        (X_IN + 5, 0, 5),
        "minecraft:repeater[facing=west,delay=1,locked=false,powered=true]",
    )?;
    b.put((X_IN + 6, 0, 5), SOLID)?;
    b.put(
        (X_IN + 7, 0, 5),
        "minecraft:redstone_wall_torch[facing=east,lit=false]",
    )?;

    // Descend 4 blocks from (X_IN + 8, 0, 5) to (X_IN + 12, -4, 5)
    for k in 0..=4i32 {
        b.on_floor((X_IN + 8 + k, -k, 5), DUST)?;
    }
    let mut gx = X_IN + 12;
    let mut grun = 5i32;

    // Run east underneath ShiftDisplay at y = -4, z = 5 to x = 64
    while gx < 64 {
        gx += 1;
        if grun >= 12 && gx < 64 {
            b.on_floor((gx, -4, 5), &repeater("west"))?;
            grun = 0;
        } else {
            b.on_floor((gx, -4, 5), DUST)?;
            grun += 1;
        }
    }

    // Turn south at x = 64, y = -4 from z = 6 to z = 12 (2 blocks west of climb column x = 66)
    for z in 6..=12 {
        if grun >= 12 && z < 12 {
            b.on_floor((64, -4, z), &repeater("north"))?;
            grun = 0;
        } else {
            b.on_floor((64, -4, z), DUST)?;
            grun += 1;
        }
    }

    // Refresh repeater at (65, -4, 12) -> dust at (66, -4, 12) with power 15
    b.on_floor((65, -4, 12), &repeater("west"))?;
    b.on_floor((66, -4, 12), DUST)?;

    // Climb 4 blocks north along -Z at x = 66 (east of 64x64 lamp face, completely unobstructed)
    for k in 1..=4i32 {
        b.on_floor((66, -4 + k, 12 - k), DUST)?;
    }
    // (66, 0, 8) dust feeds (66, 0, 7) repeater("south") -> ShiftDisplay's clk dust at (66, 0, 6)!
    b.replace_lever(disp_clk, &repeater("south"))?;

    Ok(b.0)
}

#[test]
fn mandelbrot32_rv32im_program_size_cycles_and_ascii_fractal() {
    let rom = load_mandelbrot32_bin();
    assert!(
        rom.len() <= 256,
        "binary too large: {} words (limit 256)",
        rom.len()
    );
    let res = run_rv32im(&rom, 100_000);
    println!(
        "mandelbrot32.bin: {} words ({} bytes), {} RV32IM cycles, {} MMIO column writes",
        res.words,
        res.words * 4,
        res.cycles,
        res.mmio_writes.len()
    );
    assert_eq!(
        res.mmio_writes.len(),
        32,
        "expected exactly 32 column writes to MMIO 0x100"
    );
    assert!(
        res.cycles < 25_000,
        "cycle count {} exceeded 25,000 target",
        res.cycles
    );

    // Columns are written right-to-left (x = 31 down to 0) for ShiftDisplay!
    // Reverse into left-to-right screen order (col 0..31) for ASCII display.
    let mut screen = [0u32; 32];
    for (i, &col_word) in res.mmio_writes.iter().enumerate() {
        screen[31 - i] = col_word;
    }
    print_ascii_fractal(&screen);

    // Sanity checks on fractal geometry:
    // - Inside main cardioid (col ~21, row 15..16) must be lit.
    // - Inside period-2 bulb (col ~12, row 15..16) must be lit.
    // - Four corners (col 0 and 31, row 0 and 31) must be unlit.
    // - Vertical symmetry: bit(row) == bit(31 - row) on every column.
    let lit_count: u32 = screen.iter().map(|w| w.count_ones()).sum();
    println!("Mandelbrot lit pixels: {lit_count} / 1024");
    assert!((250..=550).contains(&lit_count), "unexpected lit pixel count {lit_count}");
    assert_ne!((screen[21] >> 15) & 1, 0, "main cardioid center should be lit");
    assert_ne!((screen[12] >> 15) & 1, 0, "period-2 bulb center should be lit");
    assert_eq!(screen[0] & 1, 0, "top-left corner should be unlit");
    assert_eq!(screen[31] & 1, 0, "top-right corner should be unlit");
    for (col, &w) in screen.iter().enumerate() {
        assert_eq!(w, w.reverse_bits(), "column {col} must be vertically symmetric");
    }
}

#[test]
fn mmio_display_tile_geometry_and_ports() {
    let tile = build_mmio_display_tile().expect("build mmio display tile");
    assert_eq!(tile.inputs["wdata"].len(), 32);
    assert_eq!(tile.inputs["mmio_we"].len(), 1);
    assert_eq!(tile.inputs["clk"].len(), 1);
    for (bit, &p) in tile.inputs["wdata"].iter().enumerate() {
        assert_eq!(p, (X_IN, 2 * bit as i32, 0));
    }
    for col in 0..32 {
        assert_eq!(tile.outputs[&format!("dark{col}")].len(), 32);
    }
    let (lo, hi) = tile.build.bounds();
    println!(
        "MMIO ShiftDisplay(32,32) structural check: {} blocks | bounds {lo:?}..{hi:?}",
        tile.build.cells.len()
    );
}

#[cfg(feature = "mc-tick")]
#[test]
fn mmio_display_32x32_mandelbrot_physical_mc_tick() {
    use nucleation_hdl::verify::simulate;
    use std::time::Instant;

    let t_start = Instant::now();
    let rom = load_mandelbrot32_bin();
    let rv = run_rv32im(&rom, 100_000);
    assert_eq!(rv.mmio_writes.len(), 32);
    assert!(rv.cycles < 25_000);

    let tile = build_mmio_display_tile().expect("build mmio display tile");
    let (lo, hi) = tile.build.bounds();
    let dims = (hi.0 - lo.0 + 1, hi.1 - lo.1 + 1, hi.2 - lo.2 + 1);
    println!(
        "MMIO ShiftDisplay(32,32) wrapper tile: {} blocks | bounds {:?}..{:?} ({}x{}x{})",
        tile.build.cells.len(),
        lo,
        hi,
        dims.0,
        dims.1,
        dims.2
    );

    let wdata_pins = &tile.inputs["wdata"];
    let mmio_we_pin = tile.inputs["mmio_we"][0];
    let clk_pin = tile.inputs["clk"][0];
    assert_eq!(wdata_pins.len(), 32);
    for (bit, &p) in wdata_pins.iter().enumerate() {
        assert_eq!(p.1, 2 * bit as i32, "wdata[{bit}] must sit at y = 2*bit");
    }

    let mut sim = simulate(&tile.build, 1000).expect("mc-tick simulate");
    sim.sim.discard_recording();

    // Helper: set wdata[32] levers to `word`.
    let set_wdata = |sim: &mut nucleation_hdl::verify::Sim, word: u32| {
        for (bit, &(x, y, z)) in wdata_pins.iter().enumerate() {
            let want = ((word >> bit) & 1) != 0;
            if sim.powered(x, y, z).unwrap() != want {
                sim.use_block(x, y, z);
            }
        }
    };
    let set_pin = |sim: &mut nucleation_hdl::verify::Sim, (x, y, z): Point, want: bool| {
        if sim.powered(x, y, z).unwrap() != want {
            sim.use_block(x, y, z);
        }
    };

    // Timing measurement 1: measure wdata[0..31] propagation to ShiftDisplay.data (-1, y_dst, 0)
    // and clk_gated propagation to ShiftDisplay.clk (66, 0, 7).
    let mut wdata_arr = [0u64; 32];
    set_wdata(&mut sim, u32::MAX);
    for gt in 1..=100u64 {
        sim.run_gt(1);
        for bit in 0..32 {
            if wdata_arr[bit] == 0 {
                let y_dst = 2 * (31 - bit) as i32;
                if sim.on(-1, y_dst, 0) {
                    wdata_arr[bit] = gt;
                }
            }
        }
        if wdata_arr.iter().all(|&t| t > 0) {
            break;
        }
    }
    let wdata_min = *wdata_arr.iter().min().unwrap();
    let wdata_max = *wdata_arr.iter().max().unwrap();
    assert!(wdata_min > 0, "some wdata bits never arrived: {wdata_arr:?}");
    set_wdata(&mut sim, 0);
    sim.run_gt(wdata_max + 10);

    // Measure clk_gated arrival at (66, 0, 6) when mmio_we = 1 vs blocked when mmio_we = 0!
    // First test mmio_we = 0: pulsing clk must NEVER energize (66, 0, 6) or shift the screen!
    set_wdata(&mut sim, u32::MAX);
    set_pin(&mut sim, mmio_we_pin, false);
    sim.run_gt(wdata_max + 4);
    set_pin(&mut sim, clk_pin, true);
    for _ in 0..50 {
        sim.run_gt(1);
        assert!(
            !sim.on(66, 0, 6),
            "clk_gated leaked to ShiftDisplay while mmio_we=0!"
        );
    }
    set_pin(&mut sim, clk_pin, false);
    sim.run_gt(60);
    // Confirm column 0 is still completely dark after gated-off clock!
    let spec = ShiftDisplay::new(32, 32);
    for row in 0..32 {
        for (x, y, z) in spec.pixel(0, row).unwrap() {
            assert_eq!(
                sim.block(x, y, z),
                "minecraft:redstone_lamp[lit=false]",
                "pixel (0,{row}) lit despite mmio_we=0!"
            );
        }
    }

    // Now measure clk_gated arrival with mmio_we = 1 (using wdata = 0 so screen stays blank).
    set_wdata(&mut sim, 0);
    set_pin(&mut sim, mmio_we_pin, true);
    sim.run_gt(wdata_max + 4);
    set_pin(&mut sim, clk_pin, true);
    let mut clk_gate_gt = 0u64;
    for gt in 1..=120u64 {
        sim.run_gt(1);
        if sim.on(66, 0, 6) {
            clk_gate_gt = gt;
            break;
        }
    }
    assert!(clk_gate_gt > 0, "clk_gated never reached ShiftDisplay.clk!");
    sim.run_gt(40);
    set_pin(&mut sim, clk_pin, false);
    set_pin(&mut sim, mmio_we_pin, false);
    sim.run_gt(80);

    println!(
        "Wrapper timing: wdata arrival = {wdata_min}..{wdata_max} gt (skew {} gt), \
         clk_gated -> ShiftDisplay.clk = {clk_gate_gt} gt",
        wdata_max - wdata_min
    );

    // Fixed cycle protocol matching CPU + ShiftDisplay(32,32) setup/hold margins:
    // - Wrapper clk_gated arrives at ShiftDisplay.clk at t = +34 gt; wdata arrives at t = +18..38 gt.
    // - Setup: assert wdata and mmio_we `SETUP_GT = 16` gt before clk rises (worst-case wdata arrives
    //   at t = 38 - 16 = +22 gt, 12 gt BEFORE clk_gated even reaches ShiftDisplay.clk!).
    // - Clock high: `CLK_HIGH_GT = 40` gt (matches ShiftDisplay's 40 gt high spec).
    // - Hold: ShiftDisplay holds up to t_disp_clk + 60 = 34 + 60 = 94 gt; fastest wdata takes 18 gt,
    //   so holding wdata until 40 + 40 = 80 gt guarantees arrival of next data >= 98 gt > 94 gt!
    // - Low recovery: total clk low = 40 + 16 = 56 gt >= 40 gt spec.
    const SETUP_GT: u64 = 16;
    const CLK_HIGH_GT: u64 = 40;
    const HOLD_POST_FALL_GT: u64 = 40;
    const CLK_LOW_REST_GT: u64 = 16;
    const CYCLE_GT: u64 = SETUP_GT + CLK_HIGH_GT + HOLD_POST_FALL_GT + CLK_LOW_REST_GT;

    let tick_before_frame = sim.sim.tick_count();

    // Stream all 32 Mandelbrot columns (right-to-left) through the physical MMIO wrapper!
    // Every 8th column, also inject a non-MMIO CPU cycle (mmio_we = 0, wdata = 0xAAAA_5555)
    // to prove clock gating protects the display during regular CPU instructions.
    for (step, &col_word) in rv.mmio_writes.iter().enumerate() {
        if step % 8 == 4 {
            set_wdata(&mut sim, 0xAAAA_5555);
            set_pin(&mut sim, mmio_we_pin, false);
            sim.run_gt(SETUP_GT);
            set_pin(&mut sim, clk_pin, true);
            sim.run_gt(CLK_HIGH_GT);
            set_pin(&mut sim, clk_pin, false);
            sim.run_gt(HOLD_POST_FALL_GT + CLK_LOW_REST_GT);
        }

        // MMIO write cycle: drive wdata = col_word, mmio_we = 1, pulse clk!
        set_wdata(&mut sim, col_word);
        set_pin(&mut sim, mmio_we_pin, true);
        sim.run_gt(SETUP_GT);
        set_pin(&mut sim, clk_pin, true);
        sim.run_gt(CLK_HIGH_GT);
        set_pin(&mut sim, clk_pin, false);
        // Hold wdata & mmio_we past ShiftDisplay capture, then challenge with inverted garbage!
        sim.run_gt(HOLD_POST_FALL_GT);
        set_pin(&mut sim, mmio_we_pin, false);
        set_wdata(&mut sim, !col_word);
        sim.run_gt(CLK_LOW_REST_GT);
    }

    // Final settle for last column's lamp pipeline (pixel torches + lamps)
    sim.run_gt(60);
    let frame_gt = sim.sim.tick_count() - tick_before_frame;

    // Verify ALL 32x32 = 1,024 logical pixels = 4,096 individual redstone lamps!
    let mut expected_screen = [0u32; 32];
    for (i, &col_word) in rv.mmio_writes.iter().enumerate() {
        expected_screen[31 - i] = col_word;
    }

    let mut mismatches = Vec::new();
    let mut lamps_checked = 0usize;
    let mut lamps_lit = 0usize;
    for col in 0..32usize {
        let col_word = expected_screen[col];
        let dark_bus = &tile.outputs[&format!("dark{col}")];
        for row in 0..32usize {
            let want_lit = ((col_word >> row) & 1) != 0;
            let (dx, dy, dz) = dark_bus[row];
            let got_lit = !sim.on(dx, dy, dz);
            if got_lit != want_lit {
                mismatches.push((col, row, want_lit, got_lit));
            }
            for (lx, ly, lz) in spec.pixel(col, row).unwrap() {
                let is_lit = sim.block(lx, ly, lz) == "minecraft:redstone_lamp[lit=true]";
                if is_lit == want_lit {
                    lamps_checked += 1;
                }
                if is_lit {
                    lamps_lit += 1;
                }
            }
        }
    }
    if !mismatches.is_empty() {
        println!("MISMATCHES ({}): {:?}", mismatches.len(), &mismatches[..mismatches.len().min(20)]);
        let mut actual_screen = [0u32; 32];
        for col in 0..32usize {
            let dark_bus = &tile.outputs[&format!("dark{col}")];
            for row in 0..32usize {
                let (dx, dy, dz) = dark_bus[row];
                if !sim.on(dx, dy, dz) {
                    actual_screen[col] |= 1u32 << row;
                }
            }
        }
        println!("ACTUAL MC-TICK SCREEN:");
        print_ascii_fractal(&actual_screen);
        panic!("{} pixel mismatches", mismatches.len());
    }

    println!(
        "VERIFIED 64x64 REDSTONE LAMP DISPLAY IN MC-TICK: {lamps_checked}/4096 lamps exact \
         ({lamps_lit} lit = {} pixels) | cycle={CYCLE_GT} gt | frame_sim={frame_gt} gt | wall={:.2}s",
        lamps_lit / 4,
        t_start.elapsed().as_secs_f64()
    );
    assert_eq!(lamps_checked, 4096);
}
