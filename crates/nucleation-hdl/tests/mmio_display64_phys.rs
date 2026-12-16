//! Physical `mc-tick` verification, horizontal+diagonal dust crosstalk DRC, and
//! RV32IM 64x64 Mandelbrot execution for `MmioDisplay64` around `ShiftDisplay::new(64, 64)`
//! (128x128 = 16,384 redstone lamps).

pub use nucleation_hdl::{components, hardware, pla, HdlError};

#[path = "../src/hardware/mmio_display64.rs"]
mod mmio_display64;

use mmio_display64::{MmioDisplay64, X_IN};
use nucleation_hdl::hardware::Point;
use std::collections::{BTreeMap, BTreeSet};

// ============================================================================
// Part 2: RV32IM Interpreter for mandelbrot64.bin (2-word MMIO: 0x100 & 0x104)
// ============================================================================

struct Rv32im64Result {
    words: usize,
    cycles: u64,
    /// `(top_word, bot_word)` pairs written right-to-left (`col = 63` down to `0`).
    /// `top_word` (MMIO 0x100): row 0 = bit 0 .. row 31 = bit 31.
    /// `bot_word` (MMIO 0x104): row 32 = bit 0 .. row 63 = bit 31.
    columns_rtl: Vec<(u32, u32)>,
}

fn load_mandelbrot64_bin() -> Vec<u32> {
    let path = format!(
        "{}/examples/riscv/c/mandelbrot64.bin",
        env!("CARGO_MANIFEST_DIR")
    );
    let bytes = std::fs::read(&path)
        .unwrap_or_else(|e| panic!("failed to read {path}: {e} (run examples/riscv/c/build64.sh)"));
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

fn run_rv32im_64(rom: &[u32], max_cycles: u64) -> Rv32im64Result {
    let mut regs = [0u32; 32];
    let mut ram = [0u8; 256];
    let mut pc: u32 = 0;
    let mut cycles: u64 = 0;
    let mut hold_top: u32 = 0;
    let mut columns_rtl = Vec::new();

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
            0x37 => regs[rd] = insn & 0xffff_f000,
            0x17 => regs[rd] = pc.wrapping_add(insn & 0xffff_f000),
            0x6f => {
                let imm = (((insn >> 31) & 1) << 20)
                    | (((insn >> 21) & 0x3ff) << 1)
                    | (((insn >> 20) & 1) << 11)
                    | (((insn >> 12) & 0xff) << 12);
                regs[rd] = next_pc;
                next_pc = pc.wrapping_add(sign_ext(imm, 21) as u32);
            }
            0x67 => {
                let imm = sign_ext(insn >> 20, 12) as u32;
                let target = regs[rs1].wrapping_add(imm) & !1;
                regs[rd] = next_pc;
                next_pc = target;
            }
            0x63 => {
                let imm = (((insn >> 31) & 1) << 12)
                    | (((insn >> 25) & 0x3f) << 5)
                    | (((insn >> 8) & 0xf) << 1)
                    | (((insn >> 7) & 1) << 11);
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
                    next_pc = pc.wrapping_add(sign_ext(imm, 13) as u32);
                }
            }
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
            0x23 => {
                let imm = (((insn >> 25) & 0x7f) << 5) | ((insn >> 7) & 0x1f);
                let addr = regs[rs1].wrapping_add(sign_ext(imm, 12) as u32);
                let val = regs[rs2];
                match addr {
                    0x100 => {
                        assert_eq!(funct3, 2, "MMIO_LO 0x100 requires sw");
                        hold_top = val;
                    }
                    0x104 => {
                        assert_eq!(funct3, 2, "MMIO_HI 0x104 requires sw");
                        columns_rtl.push((hold_top, val));
                    }
                    _ => {
                        let a = addr as usize;
                        match funct3 {
                            0 => ram[a] = val as u8,
                            1 => ram[a..a + 2].copy_from_slice(&(val as u16).to_le_bytes()),
                            2 => ram[a..a + 4].copy_from_slice(&val.to_le_bytes()),
                            _ => panic!("unknown store funct3={funct3}"),
                        }
                    }
                }
            }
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
            0x73 => {
                assert_eq!(insn, 0x0000_0073, "expected ecall halt, got 0x{insn:08x}");
                break;
            }
            _ => panic!("unsupported opcode 0x{opcode:02x} at pc=0x{pc:x}"),
        }

        regs[0] = 0;
        pc = next_pc;
    }

    Rv32im64Result {
        words: rom.len(),
        cycles,
        columns_rtl,
    }
}

fn column_u64(top: u32, bot: u32) -> u64 {
    u64::from(top) | (u64::from(bot) << 32)
}

fn print_ascii_fractal_64(columns_ltr: &[u64; 64]) {
    println!("=== 64x64 RV32IM Mandelbrot Fractal ===");
    for row in 0..64 {
        let mut line = String::with_capacity(64);
        for &col_word in columns_ltr {
            let lit = ((col_word >> row) & 1) != 0;
            line.push(if lit { '#' } else { ' ' });
        }
        println!("|{line}|");
    }
    println!("=======================================");
}

#[test]
fn mandelbrot64_rv32im_program_size_cycles_and_ascii_fractal() {
    let rom = load_mandelbrot64_bin();
    assert!(
        rom.len() <= 256,
        "binary too large: {} words (limit 256)",
        rom.len()
    );
    let res = run_rv32im_64(&rom, 500_000);
    println!(
        "mandelbrot64.bin: {} words ({} bytes), {} RV32IM cycles, {} 2-word MMIO columns",
        res.words,
        res.words * 4,
        res.cycles,
        res.columns_rtl.len()
    );
    assert_eq!(res.columns_rtl.len(), 64, "expected 64 2-word MMIO columns");

    let mut screen = [0u64; 64];
    for (i, &(top, bot)) in res.columns_rtl.iter().enumerate() {
        assert_eq!(
            bot,
            top.reverse_bits(),
            "column {} must satisfy exact vertical mirror (bot == bitrev(top))",
            63 - i
        );
        screen[63 - i] = column_u64(top, bot);
    }
    print_ascii_fractal_64(&screen);

    let lit_count: u32 = screen.iter().map(|w| w.count_ones()).sum();
    println!("64x64 Mandelbrot lit pixels: {lit_count} / 4096 ({} lamps)", lit_count * 4);
    assert!((1000..=2200).contains(&lit_count), "unexpected lit pixel count {lit_count}");
    assert_ne!((screen[40] >> 31) & 1, 0, "main cardioid interior should be lit");
    assert_ne!((screen[24] >> 31) & 1, 0, "period-2 bulb interior should be lit");
    assert_eq!(screen[0] & 1, 0, "top-left corner should be unlit");
    assert_eq!(screen[63] & 1, 0, "top-right corner should be unlit");
}

// ============================================================================
// Part 1: Geometry, Port Check & Horizontal + Diagonal Dust Crosstalk DRC
// ============================================================================

fn is_dust(state: &str) -> bool {
    state.starts_with("minecraft:redstone_wire")
}

fn is_solid_opaque(state: &str) -> bool {
    let base = state.split('[').next().unwrap_or(state);
    matches!(
        base,
        "minecraft:orange_concrete"
            | "minecraft:light_gray_concrete"
            | "minecraft:gray_concrete"
            | "minecraft:yellow_concrete"
            | "minecraft:cyan_concrete"
            | "minecraft:stone"
    )
}

#[test]
fn mmio_display64_geometry_ports_and_crosstalk_drc() {
    let tile = MmioDisplay64::new().tile().expect("generate MmioDisplay64 tile");
    let blocks = tile.build.cells.len();
    let ((x0, y0, z0), (x1, y1, z1)) = tile.build.bounds();
    let (dx, dy, dz) = (x1 - x0 + 1, y1 - y0 + 1, z1 - z0 + 1);
    println!(
        "MmioDisplay64 geometry: blocks={blocks} | bounds=({x0}..={x1}, {y0}..={y1}, {z0}..={z1}) | dims={dx}x{dy}x{dz}"
    );

    // 1. Verify exact CPU-facing port shapes.
    assert_eq!(tile.inputs["wdata"].len(), 32);
    assert_eq!(tile.inputs["we_lo"], vec![(X_IN, 0, 4)]);
    assert_eq!(tile.inputs["we_hi"], vec![(X_IN, 0, 6)]);
    assert_eq!(tile.inputs["clk"], vec![(X_IN, 0, 8)]);
    for (bit, &p) in tile.inputs["wdata"].iter().enumerate() {
        assert_eq!(p, (X_IN, 2 * bit as i32, 0), "wdata[{bit}] must sit at y = 2*bit");
    }
    for col in 0..64 {
        assert_eq!(tile.outputs[&format!("dark{col}")].len(), 64);
    }

    // 2. Exhaustive horizontal + diagonal dust crosstalk DRC over all wrapper-routed dust.
    //    Allowed wrapper<->child handoff pairs are strictly the exact Memory holding-register
    //    input contacts: hold.data[0..32] at (-115, 2*b, -24) <-> (-114, 2*b, -24),
    //    hold.clk at (-115, -15, -21) <-> (-115, -15, -22),
    //    hold.enable at (-115, -15, -18) <-> (-114, -15, -18).
    let mut allowed_child_handoffs: BTreeSet<(Point, Point)> = BTreeSet::new();
    for bit in 0..32i32 {
        let a = (-115, 2 * bit, -24);
        let b = (-114, 2 * bit, -24);
        allowed_child_handoffs.insert((a, b));
        allowed_child_handoffs.insert((b, a));
    }
    for (a, b) in [
        ((-115, -15, -21), (-115, -15, -22)),
        ((-115, -15, -18), (-114, -15, -18)),
    ] {
        allowed_child_handoffs.insert((a, b));
        allowed_child_handoffs.insert((b, a));
    }

    let cells = &tile.build.cells;
    let labels = &tile.build.labels;
    let mut wrapper_dust = 0usize;
    let mut nets: BTreeMap<&str, usize> = BTreeMap::new();
    let mut violations = Vec::new();

    for (&p @ (x, y, z), state) in cells {
        // Check torch upward bleed on wrapper torches (outside ShiftDisplay & Memory).
        if state.starts_with("minecraft:redstone_wall_torch") && x < -115 {
            if let Some(above) = cells.get(&(x, y + 1, z)) {
                if is_solid_opaque(above) {
                    violations.push(format!(
                        "torch upward bleed: solid {above} above wall torch at {p:?}"
                    ));
                }
            }
        }
        if !is_dust(state) {
            continue;
        }
        let Some(net) = labels.get(&p) else {
            // Unlabeled dust belongs strictly to ShiftDisplay (x >= 0) or Memory (x in -115..-110, z in -26..-18).
            let in_disp = x >= 0 && (-4..=8).contains(&z);
            let in_hold = (-115..=-110).contains(&x) && (-26..=-18).contains(&z) && y <= 62;
            if !in_disp && !in_hold {
                violations.push(format!("unlabeled wrapper dust at {p:?}"));
            }
            continue;
        };
        wrapper_dust += 1;
        *nets.entry(net.as_str()).or_insert(0) += 1;

        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            // (a) Horizontal adjacency (dy = 0)
            let h = (x + dx, y, z + dz);
            if cells.get(&h).is_some_and(|s| is_dust(s)) {
                let other = labels.get(&h).map(String::as_str);
                if other != Some(net.as_str()) && !allowed_child_handoffs.contains(&(p, h)) {
                    violations.push(format!(
                        "horizontal dust crosstalk: {p:?}[{net}] <-> {h:?}[{}]",
                        other.unwrap_or("<child>")
                    ));
                }
            }

            // (b) Diagonal upward adjacency (dy = +1): connects unless cut by solid at (x, y+1, z)
            let u = (x + dx, y + 1, z + dz);
            if cells.get(&u).is_some_and(|s| is_dust(s)) {
                let cut = cells.get(&(x, y + 1, z)).is_some_and(|s| is_solid_opaque(s));
                if !cut {
                    let other = labels.get(&u).map(String::as_str);
                    if other != Some(net.as_str()) && !allowed_child_handoffs.contains(&(p, u)) {
                        violations.push(format!(
                            "diagonal (+1) dust crosstalk: {p:?}[{net}] -> {u:?}[{}]",
                            other.unwrap_or("<child>")
                        ));
                    }
                }
            }

            // (c) Diagonal downward adjacency (dy = -1): connects unless cut by solid at (x+dx, y, z+dz)
            let d = (x + dx, y - 1, z + dz);
            if cells.get(&d).is_some_and(|s| is_dust(s)) {
                let cut = cells.get(&(x + dx, y, z + dz)).is_some_and(|s| is_solid_opaque(s));
                if !cut {
                    let other = labels.get(&d).map(String::as_str);
                    if other != Some(net.as_str()) && !allowed_child_handoffs.contains(&(p, d)) {
                        violations.push(format!(
                            "diagonal (-1) dust crosstalk: {p:?}[{net}] -> {d:?}[{}]",
                            other.unwrap_or("<child>")
                        ));
                    }
                }
            }
        }
    }

    println!(
        "MmioDisplay64 crosstalk DRC: {wrapper_dust} wrapper dust cells across {} nets -> {} unexpected pairs",
        nets.len(),
        violations.len()
    );
    for v in violations.iter().take(20) {
        eprintln!("  DRC VIOLATION: {v}");
    }
    assert!(
        violations.is_empty(),
        "DRC failed with {} unexpected crosstalk pairs",
        violations.len()
    );
}

// ============================================================================
// Part 1 + 2 Combined: Full 128x128 = 16,384 Redstone Lamps in mc-tick!
// ============================================================================

#[cfg(feature = "mc-tick")]
#[test]
fn mmio_display64_16384_lamps_mandelbrot_physical_mc_tick() {
    use nucleation_hdl::{
        verify::{simulate, Sim},
        ShiftDisplay,
    };
    use std::time::Instant;

    let t_start = Instant::now();
    let rom = load_mandelbrot64_bin();
    let rv = run_rv32im_64(&rom, 500_000);
    assert_eq!(rv.columns_rtl.len(), 64);

    let tile = MmioDisplay64::new().tile().expect("generate MmioDisplay64 tile");
    let (lo, hi) = tile.build.bounds();
    let dims = (hi.0 - lo.0 + 1, hi.1 - lo.1 + 1, hi.2 - lo.2 + 1);
    println!(
        "MMIO ShiftDisplay(64,64) wrapper tile: {} blocks | bounds {lo:?}..{hi:?} ({}x{}x{})",
        tile.build.cells.len(),
        dims.0,
        dims.1,
        dims.2
    );

    let wdata_pins = &tile.inputs["wdata"];
    let we_lo_pin = tile.inputs["we_lo"][0];
    let we_hi_pin = tile.inputs["we_hi"][0];
    let clk_pin = tile.inputs["clk"][0];

    let mut sim = simulate(&tile.build, 1000).expect("mc-tick simulate");
    sim.sim.discard_recording();

    let set_wdata = |sim: &mut Sim, word: u32| {
        for (bit, &(x, y, z)) in wdata_pins.iter().enumerate() {
            let want = ((word >> bit) & 1) != 0;
            if sim.powered(x, y, z).unwrap() != want {
                sim.use_block(x, y, z);
            }
        }
    };
    let set_pin = |sim: &mut Sim, (x, y, z): Point, want: bool| {
        if sim.powered(x, y, z).unwrap() != want {
            sim.use_block(x, y, z);
        }
    };

    // 1. Measure live wdata[0..32] propagation to ShiftDisplay.data[32..64] (bottom y = 62..0)
    //    and to hold_reg.data[0..32] at (-115, 2*bit, -24).
    let mut bot_arr = [0u64; 32];
    let mut hold_in_arr = [0u64; 32];
    set_wdata(&mut sim, u32::MAX);
    for gt in 1..=120u64 {
        sim.run_gt(1);
        for bit in 0..32 {
            let y_src = 2 * bit as i32;
            let y_bot = 2 * (31 - bit) as i32;
            if hold_in_arr[bit] == 0 && sim.on(-115, y_src, -24) {
                hold_in_arr[bit] = gt;
            }
            if bot_arr[bit] == 0 && sim.on(-1, y_bot, 0) {
                bot_arr[bit] = gt;
            }
        }
        if bot_arr.iter().all(|&t| t > 0) && hold_in_arr.iter().all(|&t| t > 0) {
            break;
        }
    }
    let bot_min = *bot_arr.iter().min().unwrap();
    let bot_max = *bot_arr.iter().max().unwrap();
    let hold_in_max = *hold_in_arr.iter().max().unwrap();
    assert!(bot_min > 0, "some bottom wdata bits never arrived: {bot_arr:?}");
    assert!(hold_in_max > 0, "some hold_reg data bits never arrived");

    // 2. Verify we_lo = 1, we_hi = 0 latches wdata = u32::MAX into hold_reg WITHOUT pulsing
    //    ShiftDisplay.clk at (130, 0, 6), and measure top[0..32] propagation to (-1, 126..64, 0).
    set_pin(&mut sim, we_lo_pin, true);
    set_pin(&mut sim, we_hi_pin, false);
    sim.run_gt(24);
    set_pin(&mut sim, clk_pin, true);
    let mut top_arr = [0u64; 32];
    for gt in 1..=44u64 {
        sim.run_gt(1);
        assert!(
            !sim.on(130, 0, 6),
            "ShiftDisplay.clk pulsed during we_lo=1, we_hi=0!"
        );
        for bit in 0..32 {
            let y_top = 2 * (63 - bit) as i32;
            if top_arr[bit] == 0 && sim.on(-1, y_top, 0) {
                top_arr[bit] = gt;
            }
        }
    }
    set_pin(&mut sim, clk_pin, false);
    for gt in 45..=140u64 {
        sim.run_gt(1);
        assert!(
            !sim.on(130, 0, 6),
            "ShiftDisplay.clk pulsed after we_lo=1, we_hi=0!"
        );
        for bit in 0..32 {
            let y_top = 2 * (63 - bit) as i32;
            if top_arr[bit] == 0 && sim.on(-1, y_top, 0) {
                top_arr[bit] = gt;
            }
        }
    }
    let top_min = *top_arr.iter().min().unwrap();
    let top_max = *top_arr.iter().max().unwrap();
    assert!(top_min > 0, "some top held bits never arrived at ShiftDisplay.data: {top_arr:?}");

    // Confirm screen is STILL 100% dark after we_lo latch!
    let spec = ShiftDisplay::new(64, 64);
    for row in 0..64 {
        for (x, y, z) in spec.pixel(0, row).unwrap() {
            assert_eq!(
                sim.block(x, y, z),
                "minecraft:redstone_lamp[lit=false]",
                "pixel (0,{row}) lit during we_lo=1!"
            );
        }
    }

    // Clear hold_reg back to 0 and measure (we_hi & clk) -> ShiftDisplay.clk arrival at (130, 0, 6).
    set_wdata(&mut sim, 0);
    set_pin(&mut sim, we_lo_pin, true);
    set_pin(&mut sim, we_hi_pin, false);
    sim.run_gt(24);
    set_pin(&mut sim, clk_pin, true);
    sim.run_gt(40);
    set_pin(&mut sim, clk_pin, false);
    set_pin(&mut sim, we_lo_pin, false);
    sim.run_gt(100);

    set_pin(&mut sim, we_hi_pin, true);
    sim.run_gt(24);
    set_pin(&mut sim, clk_pin, true);
    let mut clk_gate_gt = 0u64;
    for gt in 1..=120u64 {
        sim.run_gt(1);
        if sim.on(130, 0, 6) {
            clk_gate_gt = gt;
            break;
        }
    }
    assert!(clk_gate_gt > 0, "clk_gated never reached ShiftDisplay.clk at (130, 0, 6)!");
    sim.run_gt(40);
    set_pin(&mut sim, clk_pin, false);
    set_pin(&mut sim, we_hi_pin, false);
    sim.run_gt(100);

    println!(
        "Wrapper timing: hold_in <= {hold_in_max} gt | bot wdata = {bot_min}..{bot_max} gt (skew {} gt) | \
         we_lo clk->top_disp = {top_min}..{top_max} gt | (we_hi & clk)->ShiftDisplay.clk = {clk_gate_gt} gt",
        bot_max - bot_min
    );

    // 3. Stream ALL 64 Mandelbrot columns via the 2-word MMIO protocol:
    //    Cycle A (we_lo = 1, we_hi = 0): write `top` into hold_reg (no ShiftDisplay shift!)
    //    Cycle B (we_lo = 0, we_hi = 1): present `bot` on wdata + pulse ShiftDisplay.clk!
    //    Every 16th column, inject an idle cycle (we_lo = 0, we_hi = 0, wdata = 0xDEAD_BEEF)
    //    to prove neither hold_reg nor ShiftDisplay is disturbed by non-MMIO CPU cycles!
    const LO_SETUP_GT: u64 = 16;
    const LO_HIGH_GT: u64 = 32;
    const LO_HOLD_GT: u64 = 48; // covers hold_reg hold + top propagation to ShiftDisplay.data
    const LO_CYCLE_GT: u64 = LO_SETUP_GT + LO_HIGH_GT + LO_HOLD_GT;

    // For ShiftDisplay(64,64): clk_gated reaches (130,0,6) at +clk_gate_gt (~48 gt),
    // and ShiftDisplay needs data held 60 gt after ShiftDisplay.clk rises (total ~108 gt).
    // Fastest bot wdata arrives in ~bot_min (~24 gt), so holding bot until 44 + 44 = 88 gt
    // guarantees next-cycle data arrives >= 88 + 24 = 112 gt > 108 gt!
    const HI_SETUP_GT: u64 = 24;
    const HI_HIGH_GT: u64 = 44;
    const HI_HOLD_GT: u64 = 44;
    const HI_LOW_REST_GT: u64 = 16;
    const HI_CYCLE_GT: u64 = HI_SETUP_GT + HI_HIGH_GT + HI_HOLD_GT + HI_LOW_REST_GT;

    let tick_before_frame = sim.sim.tick_count();

    for (step, &(top_word, bot_word)) in rv.columns_rtl.iter().enumerate() {
        // Cycle A: MMIO 0x100 (we_lo = 1, we_hi = 0) -> latch top 32 rows into hold_reg
        set_wdata(&mut sim, top_word);
        set_pin(&mut sim, we_lo_pin, true);
        set_pin(&mut sim, we_hi_pin, false);
        sim.run_gt(LO_SETUP_GT);
        set_pin(&mut sim, clk_pin, true);
        sim.run_gt(LO_HIGH_GT);
        set_pin(&mut sim, clk_pin, false);
        sim.run_gt(LO_HOLD_GT);
        set_pin(&mut sim, we_lo_pin, false);

        // Interleave an idle non-MMIO cycle every 16 columns to verify hold_reg retention
        // and ShiftDisplay clock-gate immunity between we_lo and we_hi!
        if step % 16 == 8 {
            set_wdata(&mut sim, 0xDEAD_BEEF);
            sim.run_gt(16);
            set_pin(&mut sim, clk_pin, true);
            sim.run_gt(40);
            set_pin(&mut sim, clk_pin, false);
            sim.run_gt(44);
        }

        // Cycle B: MMIO 0x104 (we_lo = 0, we_hi = 1) -> drive bot 32 rows + shift ShiftDisplay(64,64)
        set_wdata(&mut sim, bot_word);
        set_pin(&mut sim, we_hi_pin, true);
        sim.run_gt(HI_SETUP_GT);
        set_pin(&mut sim, clk_pin, true);
        sim.run_gt(HI_HIGH_GT);
        set_pin(&mut sim, clk_pin, false);
        sim.run_gt(HI_HOLD_GT);
        set_pin(&mut sim, we_hi_pin, false);
        // Challenge hold with inverted garbage on wdata
        set_wdata(&mut sim, !bot_word);
        sim.run_gt(HI_LOW_REST_GT);
    }

    // Settle final lamp output stages (pixel torches + lamps)
    sim.run_gt(80);
    let frame_gt = sim.sim.tick_count() - tick_before_frame;

    // 4. Verify ALL 64x64 = 4,096 logical pixels = 128x128 = 16,384 individual redstone lamps!
    let mut expected = [0u64; 64];
    for (i, &(top, bot)) in rv.columns_rtl.iter().enumerate() {
        expected[63 - i] = column_u64(top, bot);
    }

    let mut lamps_ok = 0usize;
    let mut lamps_lit = 0usize;
    let mut mismatches = Vec::new();
    for col in 0..64usize {
        let col_word = expected[col];
        let dark_bus = &tile.outputs[&format!("dark{col}")];
        for row in 0..64usize {
            let want_lit = ((col_word >> row) & 1) != 0;
            let (dx, dy, dz) = dark_bus[row];
            let got_lit = !sim.on(dx, dy, dz);
            if got_lit != want_lit {
                mismatches.push((col, row, want_lit, got_lit));
            }
            for (lx, ly, lz) in spec.pixel(col, row).unwrap() {
                let is_lit = sim.block(lx, ly, lz) == "minecraft:redstone_lamp[lit=true]";
                if is_lit == want_lit {
                    lamps_ok += 1;
                } else if mismatches.len() < 16 {
                    mismatches.push((col, row, want_lit, is_lit));
                }
                if is_lit {
                    lamps_lit += 1;
                }
            }
        }
    }

    if !mismatches.is_empty() {
        eprintln!(
            "FIRST MISMATCHES ({} total): {:?}",
            mismatches.len(),
            &mismatches[..mismatches.len().min(16)]
        );
        panic!("{} pixel/lamp mismatches out of 16,384 lamps", mismatches.len());
    }

    println!(
        "VERIFIED 128x128 REDSTONE LAMP DISPLAY IN MC-TICK: {lamps_ok}/16384 lamps exact \
         ({lamps_lit} lit = {} pixels) | lo_cycle={LO_CYCLE_GT} gt, hi_cycle={HI_CYCLE_GT} gt | \
         frame_sim={frame_gt} gt | wall={:.2}s",
        lamps_lit / 4,
        t_start.elapsed().as_secs_f64()
    );
    assert_eq!(lamps_ok, 16_384);
}
