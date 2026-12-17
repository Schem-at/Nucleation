//! Cycle-by-cycle physical `mc-tick` verification of the v8 3-stage pipelined RV32IM
//! Carry-Cancel processor + `MmioBarrelDisplay64` against [`crate::sim_model::PipeModel`].
#![cfg(feature = "mc-tick")]

use crate::{
    board::{
        ram_storage_bit, reg_storage_bit, CLK_LEVER, DISP_ORIGIN, EX_CTRL_EX, EX_PC_EX, EX_RD_EX,
        EX_RS1_EX, EX_RS2_EX, EX_STOP_EX, EX_VALID_EX, HALT_LAMP, RF_PC_IF, RF_PC_RF, RF_VALID_RF,
        WB_RD, WB_WE,
    },
    isa::RAM_BYTES,
    sim_model::PipeModel,
};
use nucleation_hdl::{
    hardware::Point,
    verify::{simulate, Sim},
    MmioBarrelDisplay64, Tile,
};
use std::time::{Duration, Instant};

/// Summary of one verified physical `mc-tick` run on RV32IM v8.
#[derive(Clone, Debug)]
pub struct Report {
    pub edges: usize,
    pub retired: usize,
    pub flushes: usize,
    pub l1_loads: usize,
    pub l1_hits: usize,
    pub disp_writes: usize,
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
    let rfq = &chip.outputs["rf_strip.q"];
    let exq = &chip.outputs["ex_strip.q"];
    let wbq = &chip.outputs["wb_strip.q"];
    let pc_if = sample(s, &rfq[RF_PC_IF..RF_PC_IF + 8]);
    let pc_rf = sample(s, &rfq[RF_PC_RF..RF_PC_RF + 8]);
    let v_rf = read(s, rfq[RF_VALID_RF]);
    let pc_ex = sample(s, &exq[EX_PC_EX..EX_PC_EX + 8]);
    let v_ex = read(s, exq[EX_VALID_EX]);
    let stop = read(s, exq[EX_STOP_EX]);
    let rs1 = sample(s, &exq[EX_RS1_EX..EX_RS1_EX + 5]);
    let rs2 = sample(s, &exq[EX_RS2_EX..EX_RS2_EX + 5]);
    let rd = sample(s, &exq[EX_RD_EX..EX_RD_EX + 5]);
    let ctrl = sample(s, &exq[EX_CTRL_EX..EX_CTRL_EX + 28]);
    let rd_wb = sample(s, &wbq[WB_RD..WB_RD + 5]);
    let we_wb = read(s, wbq[WB_WE]);
    let imm_gen = opt(&chip.outputs, "inline_imm.imm");
    let imm_rf = opt(&chip.outputs, "imm_rf.q");
    let imm_ex = opt(&chip.outputs, "imm_ex.q");
    let id_a = opt(&chip.outputs, "id_ex_a.q");
    let id_b = opt(&chip.outputs, "id_ex_b.q");
    let wb_l = opt(&chip.outputs, "wb_last.q");
    let eq_a = opt(&chip.outputs, "eq_a.hit");
    let eq_b = opt(&chip.outputs, "eq_b.hit");
    let fwd_a = opt(&chip.outputs, "fwd_a.y");
    let fwd_b = opt(&chip.outputs, "fwd_b.y");
    let mux_a = opt(&chip.outputs, "mux_a.y");
    let mux_b = opt(&chip.outputs, "mux_b.y");
    let alu_y = chip.outputs.get("alu.y").map(|v| sample(s, &v[..32])).unwrap_or(0);
    let mul_y = opt(&chip.outputs, "mul.y");
    let sh_y = opt(&chip.outputs, "shift.y");
    let ram_y = opt(&chip.outputs, "ram.rdata");
    let fdata = opt(&chip.inputs, "file.data");
    let br = opt(&chip.outputs, "br_slt.q");
    let eg = opt(&chip.outputs, "exec_gate.q");
    let dm = opt(&chip.outputs, "mmio_demux.q");
    let pcn = opt(&chip.outputs, "pc_mux_next.y");
    let prog = opt(&chip.outputs, "program.q");
    let ii_inst = opt(&chip.inputs, "inline_imm.inst");
    let ii_sels = (opt(&chip.inputs, "inline_imm.sel_u") << 4)
        | (opt(&chip.inputs, "inline_imm.sel_j") << 3)
        | (opt(&chip.inputs, "inline_imm.sel_i") << 2)
        | (opt(&chip.inputs, "inline_imm.sel_b") << 1)
        | opt(&chip.inputs, "inline_imm.sel_s");
    let eqa_rs = opt(&chip.inputs, "eq_a.rs");
    let eqa_rd = opt(&chip.inputs, "eq_a.rd");
    let eqa_we = opt(&chip.inputs, "eq_a.we");
    let eqb_rs = opt(&chip.inputs, "eq_b.rs");
    let eqb_rd = opt(&chip.inputs, "eq_b.rd");
    let eqb_we = opt(&chip.inputs, "eq_b.we");
    format!(
        "[v8 diag edge={edge}] PC_IF={pc_if:#04x} PC_RF={pc_rf:#04x}(V={v_rf}) PC_EX={pc_ex:#04x}(V={v_ex} S={stop}) \
         rs1={rs1} rs2={rs2} rd={rd} ctrl={ctrl:#09x}\n\
         \x20 prog={prog:#010x} ii.in(inst={ii_inst:#010x} u/j/i/b/s={ii_sels:#07b}) imm(gen={imm_gen:#010x} rf={imm_rf:#010x} ex={imm_ex:#010x})\n\
         \x20 fwd(rd_wb={rd_wb} we_wb={we_wb} wb_last={wb_l:#010x} eq_a={eq_a}[rs={eqa_rs} rd={eqa_rd} we={eqa_we}] eq_b={eq_b}[rs={eqb_rs} rd={eqb_rd} we={eqb_we}]) id_a={id_a:#010x} id_b={id_b:#010x}\n\
         \x20 fwd_a={fwd_a:#010x} fwd_b={fwd_b:#010x} mux_a={mux_a:#010x} mux_b={mux_b:#010x}\n\
         \x20 alu={alu_y:#010x} mul={mul_y:#010x} sh={sh_y:#010x} ram={ram_y:#010x} wb={fdata:#010x}\n\
         \x20 br_slt={br:#04b} exec_gate={eg:#06b} mmio_demux={dm:#07b} pc_mux_next={pcn:#04x}"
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
    p: &PipeModel,
    edge: usize,
    prev_diag: &str,
) -> Result<(), String> {
    for reg in 0..32 {
        let want = p.regs[reg];
        for z_copy in [2, -2] {
            let got = read_reg_copy(s, reg, z_copy);
            if got != want {
                dump_diag(s, chip, edge, prev_diag);
                return Err(format!(
                    "edge {edge}: x{reg} (port z={z_copy}) mismatch: got {got:#010x}, want {want:#010x} (pc_ex={:#04x}, retired={})",
                    u32::from(p.pc_ex) << 2, p.retired
                ));
            }
        }
    }
    for addr in 0..RAM_BYTES {
        let want = p.ram[addr];
        let got = read_ram_byte(s, addr);
        if got != want {
            dump_diag(s, chip, edge, prev_diag);
            return Err(format!(
                "edge {edge}: RAM[{addr:#04x}] mismatch: got {got:#04x}, want {want:#04x} (pc_ex={:#04x}, retired={})",
                u32::from(p.pc_ex) << 2, p.retired
            ));
        }
    }
    let halt_got = lit(s, HALT_LAMP);
    if halt_got != p.halted() {
        dump_diag(s, chip, edge, prev_diag);
        return Err(format!(
            "edge {edge}: HALT_LAMP mismatch: got {halt_got}, want {}",
            p.halted()
        ));
    }
    Ok(())
}

/// Verify all 64×64 logical pixels (128×128 = 16,384 redstone lamps) of the on-board
/// `MmioBarrelDisplay64` at `DISP_ORIGIN` against `p.disp_cols`.
fn check_barrel_display_lamps(s: &Sim, p: &PipeModel) -> Result<(), String> {
    let spec = MmioBarrelDisplay64::new();
    let (ox, oy, oz) = DISP_ORIGIN;
    let mut mismatches = 0usize;
    let mut first_err = String::new();
    for (col, &col_word) in p.disp_cols.iter().enumerate() {
        for row in 0..64usize {
            let want = ((col_word >> row) & 1) != 0;
            for (lx, ly, lz) in spec.pixel(col, row).unwrap() {
                let got = lit(s, (ox + lx, oy + ly, oz + lz));
                if got != want {
                    if mismatches == 0 {
                        first_err = format!(
                            "MmioBarrelDisplay64 pixel ({col},{row}) lamp ({},{},{}) mismatch: got {got}, want {want}",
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

#[allow(dead_code)]
pub fn verify(chip: &Tile, rom: &[u32], period: u64, limit: usize) -> Result<Report, String> {
    verify_with_dump(chip, rom, period, limit, None)
}

/// Cycle-by-cycle physical verification of RV32IM v8 against [`PipeModel`],
/// optionally dumping live post-halt block states (including glowing display lamps) to `dump_sim_path`.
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

    let rfq = &chip.outputs["rf_strip.q"];
    let exq = &chip.outputs["ex_strip.q"];
    let wbq = &chip.outputs["wb_strip.q"];
    let osc_enable = chip.inputs.get("osc.enable").map(|v| v[0]);
    let cc_q0 = chip.outputs.get("cache_ctrl.q").map(|v| v[0]);
    let cc_q1 = chip.outputs.get("cache_ctrl.q").map(|v| v[1]);
    let mut p = PipeModel::new();
    let mut l1_loads = 0usize;
    let mut l1_hits = 0usize;

    let start = Instant::now();
    let mut elapsed = Duration::ZERO;
    let mut prev_diag = String::new();

    for edge in 0..=limit {
        if edge > 0 {
            prev_diag = format_diag(&s, chip, edge - 1);
            if p.valid_ex && !p.stop_ex {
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
                let expect_high = if p.halted() { 0 } else { 15 };
                if s.power(cx, cy, cz) != expect_high {
                    dump_diag(&s, chip, edge, &prev_diag);
                    return Err(format!(
                        "edge {edge}: osc.clk rising expected {expect_high}, got {} (halted={})",
                        s.power(cx, cy, cz),
                        p.halted()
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

            if !p.halted() {
                p.step_cycle(rom);
            }
        }

        // Verify ALL 32 registers (both port copies), ALL 256 RAM bytes, and HALT_LAMP!
        check_arch_state(&s, chip, &p, edge, &prev_diag)?;

        // Verify pipeline stage registers (`rf_strip`, `ex_strip`, `wb_strip`):
        let got_stop = read(&s, exq[EX_STOP_EX]);
        let got_vex = read(&s, exq[EX_VALID_EX]);
        let got_vrf = read(&s, rfq[RF_VALID_RF]);
        let got_pc_if = sample(&s, &rfq[RF_PC_IF..RF_PC_IF + 8]) as u8;
        let got_pc_rf = sample(&s, &rfq[RF_PC_RF..RF_PC_RF + 8]) as u8;
        let got_pc_ex = sample(&s, &exq[EX_PC_EX..EX_PC_EX + 8]) as u8;
        let got_we_wb = read(&s, wbq[WB_WE]);
        let got_rd_wb = sample(&s, &wbq[WB_RD..WB_RD + 5]) as u8;

        if got_stop != p.stop_ex {
            dump_diag(&s, chip, edge, &prev_diag);
            return Err(format!("edge {edge}: STOP mismatch: got {got_stop}, want {}", p.stop_ex));
        }
        if !p.halted() {
            if got_vex != p.valid_ex || got_vrf != p.valid_rf {
                dump_diag(&s, chip, edge, &prev_diag);
                return Err(format!(
                    "edge {edge}: VALID mismatch: got (rf={got_vrf}, ex={got_vex}), want (rf={}, ex={})",
                    p.valid_rf, p.valid_ex
                ));
            }
            if got_pc_if != p.pc_if {
                dump_diag(&s, chip, edge, &prev_diag);
                return Err(format!(
                    "edge {edge}: PC_IF mismatch: got {:#04x}, want {:#04x}",
                    u32::from(got_pc_if) << 2,
                    u32::from(p.pc_if) << 2
                ));
            }
            if p.valid_rf && got_pc_rf != p.pc_rf {
                dump_diag(&s, chip, edge, &prev_diag);
                return Err(format!(
                    "edge {edge}: PC_RF mismatch: got {:#04x}, want {:#04x}",
                    u32::from(got_pc_rf) << 2,
                    u32::from(p.pc_rf) << 2
                ));
            }
            if p.valid_ex && got_pc_ex != p.pc_ex {
                dump_diag(&s, chip, edge, &prev_diag);
                return Err(format!(
                    "edge {edge}: PC_EX mismatch: got {:#04x}, want {:#04x}",
                    u32::from(got_pc_ex) << 2,
                    u32::from(p.pc_ex) << 2
                ));
            }
            if got_we_wb != p.reg_we_wb || (p.reg_we_wb && got_rd_wb != p.rd_wb) {
                dump_diag(&s, chip, edge, &prev_diag);
                return Err(format!(
                    "edge {edge}: WB forward tag mismatch: got (we={got_we_wb}, rd={got_rd_wb}), want (we={}, rd={})",
                    p.reg_we_wb, p.rd_wb
                ));
            }
        } else if elapsed.is_zero() {
            elapsed = start.elapsed();
            if osc_enable.is_none() {
                s.run_gt(120);
                check_barrel_display_lamps(&s, &p)?;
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
                    retired: p.retired,
                    flushes: p.flushes,
                    l1_loads,
                    l1_hits,
                    disp_writes: p.disp_writes,
                    readout: p.readout(),
                    elapsed,
                });
            }
        } else {
            s.run_gt(120);
            check_barrel_display_lamps(&s, &p)?;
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
                retired: p.retired,
                flushes: p.flushes,
                l1_loads,
                l1_hits,
                disp_writes: p.disp_writes,
                readout: p.readout(),
                elapsed,
            });
        }
    }
    Err(format!(
        "v8 did not halt within {limit} edges (retired={}, pc_ex={:#04x})",
        p.retired,
        u32::from(p.pc_ex) << 2
    ))
}
