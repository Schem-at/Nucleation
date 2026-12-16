//! Cycle-by-cycle physical `mc-tick` verification of the 32-bit RV32I redstone CPU.
#![cfg(feature = "mc-tick")]

use crate::{
    board::{
        ram_storage_bit, reg_storage_bit, B_CTRL, B_PC_EX, B_PC_EX_P4, B_PC_IF, B_RD, B_RS1,
        B_RS2, B_STOP, B_VALID, CLK_LEVER, DISP_ORIGIN, HALT_LAMP,
    },
    isa::{Machine, RAM_BYTES},
};
use nucleation_hdl::{
    hardware::Point,
    verify::{simulate, Sim},
    ShiftDisplay, Tile,
};
use std::time::{Duration, Instant};

/// Summary of one verified physical `mc-tick` run.
#[derive(Clone, Debug)]
pub struct Report {
    pub edges: usize,
    pub retired: usize,
    pub flushes: usize,
    pub l1_loads: usize,
    pub l1_hits: usize,
    pub disp_cols: usize,
    pub readout: [u32; 2],
    pub elapsed: Duration,
}

fn read(s: &Sim, (x, y, z): Point) -> bool {
    s.powered(x, y, z).unwrap_or_else(|| s.on(x, y, z))
}

fn sample(s: &Sim, bits: &[Point]) -> u64 {
    bits.iter()
        .rev()
        .fold(0u64, |acc, &p| (acc << 1) | u64::from(read(s, p)))
}

fn lit(s: &Sim, (x, y, z): Point) -> bool {
    match s.block(x, y, z) {
        "minecraft:redstone_lamp[lit=true]" => true,
        "minecraft:redstone_lamp[lit=false]" => false,
        other => panic!("expected redstone_lamp at ({x},{y},{z}), got {other}"),
    }
}

fn read_reg_copy(s: &Sim, reg: usize, z_copy: i32) -> u32 {
    (0..32)
        .rev()
        .fold(0u32, |v, bit| (v << 1) | u32::from(read(s, reg_storage_bit(reg, bit, z_copy))))
}

fn read_ram_byte(s: &Sim, addr: usize) -> u8 {
    (0..8)
        .rev()
        .fold(0u8, |v, bit| (v << 1) | u8::from(read(s, ram_storage_bit(addr, bit))))
}

fn format_diag(s: &Sim, chip: &Tile, edge: usize) -> String {
    let opt = |map: &std::collections::BTreeMap<String, Vec<Point>>, k: &str| -> u64 {
        map.get(k).map(|v| sample(s, v)).unwrap_or(0)
    };
    let q = &chip.outputs["issue.q"];
    let pc_if = sample(s, &q[B_PC_IF..B_PC_IF + 8]);
    let pc_ex = sample(s, &q[B_PC_EX..B_PC_EX + 8]);
    let pc_p4 = sample(s, &q[B_PC_EX_P4..B_PC_EX_P4 + 8]);
    let valid = read(s, q[B_VALID]);
    let stop = read(s, q[B_STOP]);
    let rs1 = sample(s, &q[B_RS1..B_RS1 + 5]);
    let rs2 = sample(s, &q[B_RS2..B_RS2 + 5]);
    let rd = sample(s, &q[B_RD..B_RD + 5]);
    let ctrl = sample(s, &q[B_CTRL..B_CTRL + 28]);
    let imm = opt(&chip.outputs, "imm_reg.q");
    let prog = opt(&chip.outputs, "program.q");
    let mux_a = opt(&chip.outputs, "mux_a.y");
    let mux_b = opt(&chip.outputs, "mux_b.y");
    let mul_y = opt(&chip.outputs, "mul.y");
    let alu_y = chip
        .outputs
        .get("alu.y")
        .map(|v| sample(s, &v[..32]))
        .unwrap_or(0);
    let alu_c = chip
        .outputs
        .get("alu.y")
        .map(|v| read(s, v[32]))
        .unwrap_or(false);
    let bit_y = opt(&chip.outputs, "bit.y");
    let sh_y = opt(&chip.outputs, "shift.y");
    let sh_amt = opt(&chip.inputs, "shift.shamt");
    let sh_en = opt(&chip.inputs, "shift.enable");
    let sh_rt = opt(&chip.inputs, "shift.right");
    let sh_ar = opt(&chip.inputs, "shift.arith");
    let ram_y = opt(&chip.outputs, "ram.rdata");
    let fdata = opt(&chip.inputs, "file.data");
    let fa = opt(&chip.outputs, "file.a");
    let fb = opt(&chip.outputs, "file.b");
    let br = opt(&chip.outputs, "br_slt.q");
    let eg = opt(&chip.outputs, "exec_gate.q");
    let pcn = opt(&chip.outputs, "pc_mux_next.y");
    let p_inc = opt(&chip.outputs, "pc_inc.q");
    let c_rom = opt(&chip.outputs, "ctrl_rom.q");
    let i_rom = opt(&chip.outputs, "imm_rom.q");
    let r_we = opt(&chip.inputs, "ram.mem_we");
    let r_addr = opt(&chip.inputs, "ram.addr");
    let r_wd = opt(&chip.inputs, "ram.wdata");
    let r_sz = opt(&chip.inputs, "ram.size");
    let r_b0en = opt(&chip.inputs, "ram.bank0.enable");
    let r_b0wa = opt(&chip.inputs, "ram.bank0.write_addr");
    let r_b0d = opt(&chip.inputs, "ram.bank0.data");
    let d_lo = opt(&chip.inputs, "disp.we_lo");
    let d_hi = opt(&chip.inputs, "disp.we_hi");
    let c_hit = opt(&chip.outputs, "cache.hit");
    let c_rd = opt(&chip.outputs, "cache.rdata");
    let c_we = opt(&chip.inputs, "cache.we");
    let c_inv = opt(&chip.inputs, "cache.invalidate");
    let eg_in = opt(&chip.inputs, "exec_gate.addr");
    format!(
        "[diag edge={edge}] PC_IF={pc_if:#04x} PC_EX={pc_ex:#04x} P4={pc_p4:#04x} V={valid} S={stop} \
         rs1={rs1} rs2={rs2} rd={rd} ctrl={ctrl:#09x} imm={imm:#010x}\n\
         \x20 prog={prog:#010x} ctrl_rom={c_rom:#09x} imm_rom={i_rom:#010x} pc_inc={p_inc:#04x}\n\
         \x20 file.a={fa:#010x} file.b={fb:#010x} mux_a={mux_a:#010x} mux_b={mux_b:#010x}\n\
         \x20 alu={alu_y:#010x} (b32={alu_c}) bit={bit_y:#010x} mul={mul_y:#010x} sh={sh_y:#010x} (amt={sh_amt} en={sh_en} rt={sh_rt} ar={sh_ar}) ram={ram_y:#010x} wb={fdata:#010x}\n\
         \x20 ram.in(we={r_we} sz={r_sz} addr={r_addr:#04x} wd={r_wd:#010x} b0en={r_b0en} b0wa={r_b0wa:#04x} b0d={r_b0d:#04x}) l1(hit={c_hit} rd={c_rd:#010x} we={c_we} inv={c_inv}) disp.we(lo={d_lo} hi={d_hi}) eg.in={eg_in:#011b}\n\
         \x20 br_slt={br:#04b} exec_gate={eg:#08b} pc_mux_next={pcn:#04x}"
    )
}

fn dump_diag(s: &Sim, chip: &Tile, edge: usize, prev: &str) {
    if !prev.is_empty() {
        eprintln!("--- PREVIOUS EDGE (instruction that just committed) ---\n{prev}");
    }
    eprintln!("--- CURRENT EDGE ---\n{}", format_diag(s, chip, edge));
}

fn check_arch_state(
    s: &Sim,
    chip: &Tile,
    m: &Machine,
    edge: usize,
    prev_diag: &str,
) -> Result<(), String> {
    for reg in 0..32 {
        let want = m.regs[reg];
        for z_copy in [2, -2] {
            let got = read_reg_copy(s, reg, z_copy);
            if got != want {
                dump_diag(s, chip, edge, prev_diag);
                return Err(format!(
                    "edge {edge}: x{reg} (port z={z_copy}) mismatch: got {got:#010x}, want {want:#010x} (m.pc={:#04x}, retired={})",
                    m.pc, m.retired
                ));
            }
        }
    }
    for addr in 0..RAM_BYTES {
        let want = m.mem[addr];
        let got = read_ram_byte(s, addr);
        if got != want {
            dump_diag(s, chip, edge, prev_diag);
            return Err(format!(
                "edge {edge}: RAM[{addr:#04x}] mismatch: got {got:#04x}, want {want:#04x} (m.pc={:#04x}, retired={})",
                m.pc, m.retired
            ));
        }
    }
    let halt_got = lit(s, HALT_LAMP);
    if halt_got != m.halted {
        dump_diag(s, chip, edge, prev_diag);
        return Err(format!(
            "edge {edge}: HALT_LAMP mismatch: got {halt_got}, want {}",
            m.halted
        ));
    }
    Ok(())
}

/// Verify all 64x64 logical pixels (128x128 = 16,384 redstone lamps) of the on-board
/// `MmioDisplay64` at `DISP_ORIGIN` against `m.disp_cols`.
fn check_display_lamps(s: &Sim, m: &Machine) -> Result<(), String> {
    let spec = ShiftDisplay::new(64, 64);
    let mut expected = [0u64; 64];
    let n = m.disp_cols.len();
    // Each push shifts existing columns right by 1 (`col = 0` gets the newest column).
    for (i, &[lo, hi]) in m.disp_cols.iter().enumerate() {
        let col = n - 1 - i;
        if col < 64 {
            expected[col] = u64::from(lo) | (u64::from(hi) << 32);
        }
    }
    let (ox, oy, oz) = DISP_ORIGIN;
    let mut mismatches = 0usize;
    let mut first_err = String::new();
    for (col, &col_word) in expected.iter().enumerate() {
        for row in 0..64usize {
            let want = ((col_word >> row) & 1) != 0;
            for (lx, ly, lz) in spec.pixel(col, row).unwrap() {
                let got = lit(s, (ox + lx, oy + ly, oz + lz));
                if got != want {
                    if mismatches == 0 {
                        first_err = format!(
                            "MMIO display pixel ({col},{row}) lamp ({},{},{}) mismatch: got {got}, want {want}",
                            ox + lx,
                            oy + ly,
                            oz + lz
                        );
                    }
                    mismatches += 1;
                }
            }
        }
    }
    if mismatches > 0 {
        return Err(format!("{first_err} ({mismatches} total lamp mismatches)"));
    }
    Ok(())
}

/// Run the compiled program on the physical redstone board in `mc-tick`,
/// checking every register, every RAM byte, `PC`, `VALID`, `STOP`, `HALT_LAMP`,
/// all 16,384 MMIO display lamps, and oscillator waveform against `isa::Machine` on every clock edge.
#[allow(dead_code)]
pub fn verify(chip: &Tile, rom: &[u32], period: u64, limit: usize) -> Result<Report, String> {
    verify_with_dump(chip, rom, period, limit, None)
}

/// Same as [`verify`], optionally dumping the live post-halt physical Minecraft block states
/// (including glowing `redstone_lamp[lit=true]` pixels on the 64x64 MMIO screen!) to `dump_sim_path`.
pub fn verify_with_dump(
    chip: &Tile,
    rom: &[u32],
    period: u64,
    limit: usize,
    dump_sim_path: Option<&str>,
) -> Result<Report, String> {
    use std::io::Write;
    let mut s = simulate(&chip.build, 5000)?;
    s.sim.discard_recording();

    let q = &chip.outputs["issue.q"];
    let osc_enable = chip.inputs.get("osc.enable").map(|v| v[0]);
    let cc_q0 = chip.outputs.get("cache_ctrl.q").map(|v| v[0]);
    let cc_q1 = chip.outputs.get("cache_ctrl.q").map(|v| v[1]);
    let mut m = Machine::default();
    let mut l1_loads = 0usize;
    let mut l1_hits = 0usize;

    // Pipeline shadow tracking what is currently in Stage 2 (EX):
    // Before edge 1, Stage 2 is empty (`VALID == 0`).
    let mut ex_valid = false;
    let mut ex_pc: u32 = 0;

    let start = Instant::now();
    let mut elapsed = Duration::ZERO;
    let mut prev_diag = String::new();

    for edge in 0..=limit {
        if edge > 0 {
            prev_diag = format_diag(&s, chip, edge - 1);
            if ex_valid && !m.halted {
                if let (Some(p_hit), Some(p_ram)) = (cc_q0, cc_q1) {
                    let h = read(&s, p_hit);
                    let r = read(&s, p_ram);
                    if h || r {
                        l1_loads += 1;
                        if h {
                            l1_hits += 1;
                        }
                    }
                }
            }
            if let Some((ox, oy, oz)) = osc_enable {
                if edge == 1 {
                    s.use_block(ox, oy, oz);
                    s.run_gt(3);
                }
                let (cx, cy, cz) = chip.outputs["osc.clk"][0];
                s.run_gt(1);
                let expect_high = if m.halted { 0 } else { 15 };
                if s.power(cx, cy, cz) != expect_high {
                    dump_diag(&s, chip, edge, &prev_diag);
                    return Err(format!(
                        "edge {edge}: osc.clk rising expected {expect_high}, got {} (halted={})",
                        s.power(cx, cy, cz),
                        m.halted
                    ));
                }
                s.run_gt(period / 2 - 1);
                if s.power(cx, cy, cz) != expect_high {
                    dump_diag(&s, chip, edge, &prev_diag);
                    return Err(format!(
                        "edge {edge}: osc.clk high-end expected {expect_high}, got {}",
                        s.power(cx, cy, cz)
                    ));
                }
                s.run_gt(1);
                if s.power(cx, cy, cz) != 0 {
                    dump_diag(&s, chip, edge, &prev_diag);
                    return Err(format!(
                        "edge {edge}: osc.clk falling expected 0, got {}",
                        s.power(cx, cy, cz)
                    ));
                }
                s.run_gt(period / 2 - 1);
                if s.power(cx, cy, cz) != 0 {
                    dump_diag(&s, chip, edge, &prev_diag);
                    return Err(format!(
                        "edge {edge}: osc.clk low-end expected 0, got {}",
                        s.power(cx, cy, cz)
                    ));
                }
            } else {
                let half = period / 2;
                s.use_block(CLK_LEVER.0, CLK_LEVER.1, CLK_LEVER.2);
                s.run_gt(half);
                s.use_block(CLK_LEVER.0, CLK_LEVER.1, CLK_LEVER.2);
                s.run_gt(period - half);
            }

            // On this rising edge, whatever was in Stage 2 (if valid and not already halted) just committed!
            let was_halted = m.halted;
            if ex_valid && !was_halted {
                let prev_flushes = m.flushes;
                if m.pc != ex_pc {
                    return Err(format!(
                        "edge {edge}: internal shadow ex_pc={ex_pc:#x} != m.pc={:#x}",
                        m.pc
                    ));
                }
                m.step(rom)?;
                let redirected = m.flushes > prev_flushes;
                if m.halted {
                    ex_valid = false;
                } else if redirected {
                    // Flush bubble enters Stage 2; `PC_IF` latches `m.pc`.
                    ex_valid = false;
                } else {
                    // Stage 1 instruction at `m.pc` enters Stage 2!
                    ex_valid = true;
                    ex_pc = m.pc;
                }
            } else if !was_halted {
                // Stage 2 was a bubble (reset or post-branch flush); Stage 1 at `m.pc` enters Stage 2!
                ex_valid = true;
                ex_pc = m.pc;
            }
        }

        // Verify ALL 32 registers (both port copies), ALL 256 RAM bytes, and HALT_LAMP!
        check_arch_state(&s, chip, &m, edge, &prev_diag)?;
        if m.disp_cols.is_empty() {
            let spec = ShiftDisplay::new(64, 64);
            let (ox, oy, oz) = DISP_ORIGIN;
            for row in 0..64 {
                let (lx, ly, lz) = spec.pixel(0, row).unwrap()[0];
                if lit(&s, (ox + lx, oy + ly, oz + lz)) {
                    let dm_in = sample(&s, &chip.inputs["mmio_demux.addr"]);
                    let dm_q = sample(&s, &chip.outputs["mmio_demux.q"]);
                    let d_clk = read(&s, chip.inputs["disp.clk"][0]);
                    dump_diag(&s, chip, edge, &prev_diag);
                    return Err(format!(
                        "edge {edge}: SPURIOUS display shift at col=0 row={row}! dm.in={dm_in:#08b} dm.q={dm_q:#07b} disp.clk={d_clk}"
                    ));
                }
            }
        }

        // Verify pipeline control state in `issue.q`:
        let got_valid = read(&s, q[B_VALID]);
        let got_stop = read(&s, q[B_STOP]);
        let got_pc_if = (sample(&s, &q[B_PC_IF..B_PC_IF + 8]) as u32) << 2;
        let got_pc_ex = (sample(&s, &q[B_PC_EX..B_PC_EX + 8]) as u32) << 2;

        if got_stop != m.halted {
            dump_diag(&s, chip, edge, &prev_diag);
            return Err(format!(
                "edge {edge}: issue.STOP mismatch: got {got_stop}, want {}",
                m.halted
            ));
        }
        if got_valid != ex_valid {
            dump_diag(&s, chip, edge, &prev_diag);
            return Err(format!(
                "edge {edge}: issue.VALID mismatch: got {got_valid}, want {ex_valid} (m.pc={:#04x}, halted={})",
                m.pc, m.halted
            ));
        }
        if ex_valid && got_pc_ex != ex_pc {
            dump_diag(&s, chip, edge, &prev_diag);
            return Err(format!(
                "edge {edge}: issue.PC_EX mismatch: got {got_pc_ex:#04x}, want {ex_pc:#04x}"
            ));
        }
        if !m.halted {
            let want_pc_if = if ex_valid {
                (ex_pc.wrapping_add(4)) & 0x3fc
            } else {
                m.pc & 0x3fc
            };
            if got_pc_if != want_pc_if {
                dump_diag(&s, chip, edge, &prev_diag);
                return Err(format!(
                    "edge {edge}: issue.PC_IF mismatch: got {got_pc_if:#04x}, want {want_pc_if:#04x} (ex_valid={ex_valid}, m.pc={:#04x})",
                    m.pc
                ));
            }
        } else if elapsed.is_zero() {
            elapsed = start.elapsed();
            if osc_enable.is_none() {
                s.run_gt(80);
                check_display_lamps(&s, &m)?;
                if let Some(path) = dump_sim_path {
                    let file = std::fs::File::create(path).map_err(|e| format!("create {path}: {e}"))?;
                    let mut w = std::io::BufWriter::new(file);
                    for &(x, y, z) in chip.build.cells.keys() {
                        writeln!(w, "{x} {y} {z} {}", s.block(x, y, z))
                            .map_err(|e| format!("write {path}: {e}"))?;
                    }
                    w.flush().map_err(|e| format!("flush {path}: {e}"))?;
                }
                return Ok(Report {
                    edges: edge,
                    retired: m.retired,
                    flushes: m.flushes,
                    l1_loads,
                    l1_hits,
                    disp_cols: m.disp_cols.len(),
                    readout: m.readout(),
                    elapsed,
                });
            }
            // With on-board oscillator, run one more full period to confirm `osc.clk` stays 0!
        } else {
            check_display_lamps(&s, &m)?;
            if let Some(path) = dump_sim_path {
                let file = std::fs::File::create(path).map_err(|e| format!("create {path}: {e}"))?;
                let mut w = std::io::BufWriter::new(file);
                for &(x, y, z) in chip.build.cells.keys() {
                    writeln!(w, "{x} {y} {z} {}", s.block(x, y, z))
                        .map_err(|e| format!("write {path}: {e}"))?;
                }
                w.flush().map_err(|e| format!("flush {path}: {e}"))?;
            }
            return Ok(Report {
                edges: edge - 1,
                retired: m.retired,
                flushes: m.flushes,
                l1_loads,
                l1_hits,
                disp_cols: m.disp_cols.len(),
                readout: m.readout(),
                elapsed,
            });
        }
    }
    Err(format!(
        "did not halt within {limit} edges (retired={}, pc={:#04x})",
        m.retired, m.pc
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        board::{self, PERIOD},
        isa::assemble,
        programs::PROGRAMS,
    };

    #[test]
    fn selftest_physical_mc_tick() {
        let mut chip = board::build(Some(PERIOD)).expect("build board");
        let (name, src, want) = PROGRAMS[0];
        let rom = assemble(src).expect("assemble selftest");
        board::install(&mut chip, &rom).expect("install selftest");
        let r = verify(&chip, &rom, PERIOD, 200).expect("selftest physical verify failed");
        println!(
            "{name}: PASS | edges={} retired={} flushes={} readout={:#010x} {:#010x} | {:.2?}",
            r.edges, r.retired, r.flushes, r.readout[0], r.readout[1], r.elapsed
        );
        assert_eq!(r.readout, want);
    }

    #[test]
    fn rv32im_mmio_physical_mc_tick() {
        let mut chip = board::build(Some(PERIOD)).expect("build board");
        let (name, src, want) = PROGRAMS[4];
        let rom = assemble(src).expect("assemble rv32im_mmio");
        board::install(&mut chip, &rom).expect("install rv32im_mmio");
        let r = verify(&chip, &rom, PERIOD, 200).expect("rv32im_mmio physical verify failed");
        println!(
            "{name}: PASS (16,384/16,384 lamps exact!) | edges={} retired={} flushes={} readout={:#010x} {:#010x} | {:.2?}",
            r.edges, r.retired, r.flushes, r.readout[0], r.readout[1], r.elapsed
        );
        assert_eq!(r.readout, want);
    }

    #[test]
    fn all_programs_same_fixed_board_physical_mc_tick() {
        let mut chip = board::build(Some(PERIOD)).expect("build board");
        let (lo, hi) = chip.build.bounds();
        println!(
            "Fixed RV32I board: {} blocks | {}x{}x{} | period={} gt",
            chip.build.cells.len(),
            hi.0 - lo.0 + 1,
            hi.1 - lo.1 + 1,
            hi.2 - lo.2 + 1,
            PERIOD
        );
        for &(name, src, want) in PROGRAMS {
            let rom = assemble(src).unwrap_or_else(|e| panic!("assemble {name}: {e}"));
            let changed = board::install(&mut chip, &rom).expect("install ROM");
            let r = verify(&chip, &rom, PERIOD, 1000)
                .unwrap_or_else(|e| panic!("{name} physical verify failed: {e}"));
            println!(
                "{name:10} | ROM patch {:4} cells | edges={:3} retired={:3} flushes={:3} | readout={:#010x} {:#010x} | {:.2?}",
                changed, r.edges, r.retired, r.flushes, r.readout[0], r.readout[1], r.elapsed
            );
            assert_eq!(r.readout, want, "{name} readout mismatch");
        }
    }
}
