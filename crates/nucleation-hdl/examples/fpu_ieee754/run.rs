//! Cycle-by-cycle physical `mc-tick` end-to-end verification of the `AutoBoardPlanner`-synthesized
//! IEEE-754 `binary32` FPU (`+`, `-`, `*`, `/`, `exp`, `log`, `sin`, `cos`) against [`FpuStepper`].
#![cfg(feature = "mc-tick")]

use crate::{
    board::{rf_storage_bit, rf_storage_bit_copy1},
    isa::Op,
    microcode::FpuRom,
    sim_model::{check_vector, FpuStepper},
};
use nucleation_hdl::{
    hardware::Point,
    verify::{simulate, Sim},
    PlannedBoard, Tile,
};
use std::time::{Duration, Instant};

/// One IEEE-754 physical verification test vector.
#[derive(Debug, Clone, Copy)]
pub struct PhysTestCase {
    /// Human-readable description of the edge case.
    pub label: &'static str,
    /// FPU operation (`FAdd..=FCos`).
    pub op: Op,
    /// Operand A (`binary32` bit pattern).
    pub a: u32,
    /// Operand B (`binary32` bit pattern; unused for unary ops).
    pub b: u32,
}

/// Summary of one physically verified `mc-tick` FPU execution.
#[derive(Debug, Clone)]
pub struct PhysVecResult {
    /// Test case executed.
    pub case: PhysTestCase,
    /// Physical `y_reg.q` output latched on `done == 1`.
    pub got: u32,
    /// Reference IEEE-754 bit pattern.
    pub expected: u32,
    /// ULP error against exact `f32` / `f64->f32` reference.
    pub ulp: u64,
    /// Clock cycles physically simulated from `PC = 0` to `done == 1`.
    pub cycles: usize,
    /// Wall-clock simulation time for this vector.
    pub elapsed: Duration,
}

/// Curated full IEEE-754 physical verification suite covering ALL 8 operations and edge cases.
pub fn full_physical_suite() -> Vec<PhysTestCase> {
    let f = f32::to_bits;
    vec![
        // ---- FADD ----
        PhysTestCase { label: "1.5 + 2.25 (normal)", op: Op::FAdd, a: f(1.5), b: f(2.25) },
        PhysTestCase { label: "subnormal + subnormal", op: Op::FAdd, a: 0x0000_0003, b: 0x0000_0005 },
        PhysTestCase { label: "RNE tie-to-even (even)", op: Op::FAdd, a: 0x3F80_0000, b: 0x3380_0000 },
        PhysTestCase { label: "RNE tie-to-even (odd)", op: Op::FAdd, a: 0x3F80_0001, b: 0x3380_0000 },
        PhysTestCase { label: "1.0 + (-1.0) = +0.0", op: Op::FAdd, a: f(1.0), b: f(-1.0) },
        PhysTestCase { label: "(-0.0) + (-0.0) = -0.0", op: Op::FAdd, a: 0x8000_0000, b: 0x8000_0000 },
        PhysTestCase { label: "+Inf + (-Inf) = qNaN", op: Op::FAdd, a: 0x7F80_0000, b: 0xFF80_0000 },
        // ---- FSUB ----
        PhysTestCase { label: "3.5 - 1.25 (normal)", op: Op::FSub, a: f(3.5), b: f(1.25) },
        PhysTestCase { label: "underflow to subnormal", op: Op::FSub, a: 0x0080_0001, b: 0x0080_0000 },
        PhysTestCase { label: "(-0.0) - (+0.0) = -0.0", op: Op::FSub, a: 0x8000_0000, b: 0x0000_0000 },
        // ---- FMUL ----
        PhysTestCase { label: "pi * 2.0 (normal)", op: Op::FMul, a: f(3.1415927), b: f(2.0) },
        PhysTestCase { label: "subnormal product", op: Op::FMul, a: f(2.0f32.powi(-100)), b: f(2.0f32.powi(-40)) },
        PhysTestCase { label: "0.0 * Inf = qNaN", op: Op::FMul, a: 0x0000_0000, b: 0x7F80_0000 },
        PhysTestCase { label: "overflow to -Inf", op: Op::FMul, a: f(-1e30), b: f(1e20) },
        // ---- FDIV ----
        PhysTestCase { label: "1.0 / 3.0 (exact RNE)", op: Op::FDiv, a: f(1.0), b: f(3.0) },
        PhysTestCase { label: "subnormal dividend", op: Op::FDiv, a: 0x0000_0010, b: f(2.0) },
        PhysTestCase { label: "1.0 / (-0.0) = -Inf", op: Op::FDiv, a: f(1.0), b: 0x8000_0000 },
        PhysTestCase { label: "0.0 / 0.0 = qNaN", op: Op::FDiv, a: 0x0000_0000, b: 0x0000_0000 },
        // ---- FEXP ----
        PhysTestCase { label: "exp(0.0) = 1.0", op: Op::FExp, a: f(0.0), b: 0 },
        PhysTestCase { label: "exp(1.0) = e", op: Op::FExp, a: f(1.0), b: 0 },
        PhysTestCase { label: "exp(-95.0) subnormal", op: Op::FExp, a: f(-95.0), b: 0 },
        PhysTestCase { label: "exp(100.0) = +Inf", op: Op::FExp, a: f(100.0), b: 0 },
        // ---- FLOG ----
        PhysTestCase { label: "log(1.0) = +0.0", op: Op::FLog, a: f(1.0), b: 0 },
        PhysTestCase { label: "log(2.0)", op: Op::FLog, a: f(2.0), b: 0 },
        PhysTestCase { label: "log(e)", op: Op::FLog, a: f(std::f32::consts::E), b: 0 },
        PhysTestCase { label: "log(1e-40) subnormal", op: Op::FLog, a: f(1e-40), b: 0 },
        PhysTestCase { label: "log(-1.0) = qNaN", op: Op::FLog, a: f(-1.0), b: 0 },
        PhysTestCase { label: "log(0.0) = -Inf", op: Op::FLog, a: f(0.0), b: 0 },
        // ---- FSIN ----
        PhysTestCase { label: "sin(0.0) = +0.0", op: Op::FSin, a: f(0.0), b: 0 },
        PhysTestCase { label: "sin(1.0)", op: Op::FSin, a: f(1.0), b: 0 },
        PhysTestCase { label: "sin(1e20) Payne-Hanek", op: Op::FSin, a: f(1e20), b: 0 },
        PhysTestCase { label: "sin(+Inf) = qNaN", op: Op::FSin, a: 0x7F80_0000, b: 0 },
        // ---- FCOS ----
        PhysTestCase { label: "cos(0.0) = 1.0", op: Op::FCos, a: f(0.0), b: 0 },
        PhysTestCase { label: "cos(1.0)", op: Op::FCos, a: f(1.0), b: 0 },
        PhysTestCase { label: "cos(1e20) Payne-Hanek", op: Op::FCos, a: f(1e20), b: 0 },
        PhysTestCase { label: "cos(+Inf) = qNaN", op: Op::FCos, a: 0x7F80_0000, b: 0 },
    ]
}

fn read_bit(s: &Sim, (x, y, z): Point) -> bool {
    s.powered(x, y, z).unwrap_or_else(|| s.on(x, y, z))
}

pub(crate) fn sample_bus(s: &Sim, bits: &[Point]) -> u64 {
    bits.iter()
        .rev()
        .fold(0u64, |acc, &p| (acc << 1) | u64::from(read_bit(s, p)))
}

pub(crate) fn drive_bus(s: &mut Sim, tile: &Tile, name: &str, value: u64) {
    for (bit, &(x, y, z)) in tile.inputs[name].iter().enumerate() {
        let want = ((value >> bit) & 1) != 0;
        if s.powered(x, y, z).unwrap() != want {
            s.use_block(x, y, z);
        }
    }
}

fn read_rf_reg(s: &Sim, board: &PlannedBoard, reg: usize) -> u32 {
    (0..32)
        .rev()
        .fold(0u32, |v, bit| (v << 1) | u32::from(read_bit(s, rf_storage_bit(board, reg, bit))))
}

fn read_rf_reg_copy1(s: &Sim, board: &PlannedBoard, reg: usize) -> u32 {
    (0..32)
        .rev()
        .fold(0u32, |v, bit| (v << 1) | u32::from(read_bit(s, rf_storage_bit_copy1(board, reg, bit))))
}

fn format_diag(s: &Sim, board: &PlannedBoard, edge: usize) -> String {
    let tile = &board.tile;
    let out = |k: &str| tile.outputs.get(k).map(|v| sample_bus(s, v)).unwrap_or(0);
    let inp = |k: &str| tile.inputs.get(k).map(|v| sample_bus(s, v)).unwrap_or(0);
    let pc = out("pc_reg.q");
    let u0_addr = inp("urom0.addr");
    let rf_clk = inp("rf.clk");
    let rf_en = inp("rf.enable");
    let rf_wa = inp("rf.write_addr");
    let done = out("done_reg.q");
    let y = out("y_reg.q");
    let u0 = out("urom0.q");
    let u1 = out("urom1.q");
    let u2 = out("urom2.q");
    let dec_insn = inp("dec.insn");
    let rs1 = out("dec.rs1");
    let rs2 = out("dec.rs2");
    let rd = out("dec.rd");
    let imm10 = out("dec.imm10");
    let rf_we = out("dec.rf_we");
    let rf_q0 = out("rf.q0");
    let rf_q1 = out("rf.q1");
    let rhs = out("rhs_mux.y");
    let cca_y = out("cca.y");
    let cca_wb = out("cca_post.wb");
    let bit_y = out("bitwise.y");
    let shf_y = out("shifter.y");
    let mul_y = out("mul.y");
    let clz_y = out("clz.clz");
    let crom_q = out("crom.q");
    let inp_y = out("inp.y");
    let jal_wb = out("pc_ctrl.jal_wb");
    let rf_d = inp("rf.data");
    let br_t = out("cca_post.br_taken");
    let pcctl_br = inp("pc_ctrl.br_taken");
    let pcctl_imm = inp("pc_ctrl.imm10");
    let pcctl_pc = inp("pc_ctrl.pc");
    let pc_d = inp("pc_reg.d");
    let next_pc = out("pc_ctrl.next_pc");
    let pc_stall = out("pc_ctrl.pc_stall");
    let y_stall = out("pc_ctrl.y_stall");
    let done_next = out("pc_ctrl.done_next");
    format!(
        "[FPU diag edge={edge}] pc={pc} u0.addr={u0_addr} done={done} y={y:#010x} | urom=({u0:#010x},{u1:#010x},{u2:#010x}) dec.insn={dec_insn:#010x}\n\
         \x20 dec: rs1={rs1} rs2={rs2} rd={rd} imm10={imm10:#05x} rf_we={rf_we} | rf.in(clk={rf_clk} en={rf_en} wa={rf_wa}) rf.q0={rf_q0:#010x} rf.q1={rf_q1:#010x} rhs={rhs:#010x}\n\
         \x20 exec: cca={cca_y:#011x} cca_wb={cca_wb:#010x} bit={bit_y:#010x} shf={shf_y:#010x} mul={mul_y:#010x} clz={clz_y:#04x} crom={crom_q:#010x} inp={inp_y:#010x} jal={jal_wb:#05x}\n\
         \x20 wb: rf.data={rf_d:#010x} | ctrl: br_taken={br_t}->pcctl(br={pcctl_br} imm={pcctl_imm:#05x} pc={pcctl_pc}) next_pc={next_pc}->pc_d={pc_d} pc_stall={pc_stall} y_stall={y_stall} done_next={done_next}"
    )
}

/// Persistent physical `mc-tick` session holding the synthesized FPU board.
pub struct PhysicalFpu {
    /// Synthesized board produced by `AutoBoardPlanner`.
    pub board: PlannedBoard,
    /// Microcode + constant ROMs loaded in the board.
    pub rom: FpuRom,
    /// Live `mc-tick` simulation instance.
    sim: Sim,
    /// Synchronized cycle-by-cycle reference state.
    stepper: FpuStepper,
    /// Clock period in game ticks.
    pub period_gt: u64,
}

impl PhysicalFpu {
    /// Load a synthesized `PlannedBoard` into `mc-tick` and settle initial power-on state.
    pub fn load(board: PlannedBoard, rom: FpuRom, period_gt: u64) -> Result<Self, String> {
        let t0 = Instant::now();
        let mut sim = simulate(&board.tile.build, 10_000)?;
        sim.sim.discard_recording();
        let load_ms = t0.elapsed().as_millis();
        println!(
            "Loaded {} blocks into mc-tick in {load_ms} ms (period = {period_gt} gt)",
            board.blocks
        );
        // Print clock-tree and critical bus timing telemetry from `board.timing`.
        for clk_name in ["clk_pc", "clk_done", "clk_rf", "clk_y", "cca_br_taken", "next_pc_fb", "dec_is_br", "dec_rd"] {
            if let Some(nt) = board.timing.nets().get(clk_name) {
                println!(
                    "  timing {:<12}: delay={:>4} gt ({:>3} reps, len={})",
                    nt.name, nt.delay_gt, nt.repeaters, nt.length
                );
            }
        }
        Ok(Self {
            board,
            rom,
            sim,
            stepper: FpuStepper::new(),
            period_gt,
        })
    }

    fn pulse_clock(&mut self) {
        let clk = self.board.tile.inputs["ctl_hub.clk"][0];
        let half = 40u64.min(self.period_gt / 2).max(28);
        self.sim.use_block(clk.0, clk.1, clk.2);
        self.sim.run_gt(half);
        self.sim.use_block(clk.0, clk.1, clk.2);
        self.sim.run_gt(self.period_gt.saturating_sub(half).max(16));
    }

    /// CPU-side address decode. The only data path into the board is
    /// the shared 32-bit bus. A command write also strobes synchronous start.
    pub fn write32(&mut self, addr: u32, data: u32) -> Result<(), String> {
        use crate::mmio::*;
        let slot = write_slot(addr, data)?;
        let tile = &self.board.tile;
        drive_bus(&mut self.sim, tile, "inp.args.write_addr", slot.into());
        drive_bus(&mut self.sim, tile, "inp.args.data", data.into());
        drive_bus(&mut self.sim, tile, "inp.args.enable", 1);
        self.sim.run_gt(12);
        drive_bus(&mut self.sim, tile, "inp.args.clk", 1);
        self.sim.run_gt(40);
        drive_bus(&mut self.sim, tile, "inp.args.clk", 0);
        drive_bus(&mut self.sim, tile, "inp.args.enable", 0);
        self.sim.run_gt(16);
        if addr != COMMAND {
            return Ok(());
        }

        // Synchronous reset: assert `ctl_hub.reset = 1`, settle, clock 1 edge, deassert & settle.
        drive_bus(&mut self.sim, &self.board.tile, "ctl_hub.reset", 1);
        if !self.sim.settle(2000) {
            return Err("failed to settle with reset=1".into());
        }
        self.pulse_clock();
        if !self.sim.settle(2000) {
            return Err("failed to settle after reset clock edge".into());
        }
        drive_bus(&mut self.sim, &self.board.tile, "ctl_hub.reset", 0);
        if !self.sim.settle(2000) {
            return Err("failed to settle after reset=0".into());
        }

        self.stepper.reset();
        Ok(())
    }

    /// Read the same 32 physical contacts for both result and status.
    pub fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let sel = crate::mmio::read_select(addr)?;
        drive_bus(&mut self.sim, &self.board.tile, "y_reg.read.sel", sel.into());
        if !self.sim.settle(2000) {
            return Err("read bus did not settle".into());
        }
        Ok(sample_bus(&self.sim, &self.board.tile.outputs["y_reg.read.y"]) as u32)
    }

    /// Run one CPU transaction, checking the micro-PC and both register
    /// copies every clock edge against an independent stepping model.
    pub fn run_case(&mut self, case: PhysTestCase) -> Result<PhysVecResult, String> {
        use crate::mmio::*;
        let t0 = Instant::now();
        self.write32(A, case.a)?;
        self.write32(B, case.b)?;
        self.write32(COMMAND, case.op as u32)?;
        if self.read32(STATUS)? != 0 {
            return Err("MMIO done did not clear on command".into());
        }

        // Check post-reset architectural state (`pc == 0`, `done == 0`, all 16 regs intact).
        self.check_state(&case, 0, "")?;

        const MAX_CYCLES: usize = 2048;
        let mut prev_diag = String::new();
        for edge in 1..=MAX_CYCLES {
            prev_diag = format_diag(&self.sim, &self.board, edge - 1);
            self.pulse_clock();
            self.stepper.step(&self.rom, case.op, case.a, case.b);
            self.check_state(&case, edge, &prev_diag)?;
            // Keep the read address on STATUS while clocking. No extra
            // settle time between edges can hide a late core signal.
            let done = sample_bus(&self.sim, &self.board.tile.outputs["y_reg.read.y"]);
            if done != u64::from(self.stepper.done) {
                return Err(format!("{} edge {edge}: MMIO status={done}", case.label));
            }
            if done == 1 {
                let got = self.read32(RESULT)?;
                if got != self.stepper.y {
                    eprintln!("--- PREVIOUS EDGE ---\n{prev_diag}");
                    eprintln!("--- CURRENT EDGE ---\n{}", format_diag(&self.sim, &self.board, edge));
                    return Err(format!(
                        "{} ({}): MMIO result mismatch on HALT edge {edge}: physical={got:#010x}, sim={:#010x}",
                        case.op.name(),
                        case.label,
                        self.stepper.y
                    ));
                }
                let (ulp, ok, expected) = check_vector(case.op, case.a, case.b, got);
                if !ok {
                    return Err(format!(
                        "{} ({}): IEEE-754 check failed: got={got:#010x} ({}), expected={expected:#010x} ({}), ulp={ulp}",
                        case.op.name(),
                        case.label,
                        f32::from_bits(got),
                        f32::from_bits(expected),
                    ));
                }
                return Ok(PhysVecResult {
                    case,
                    got,
                    expected,
                    ulp,
                    cycles: edge,
                    elapsed: t0.elapsed(),
                });
            }
        }
        Err(format!(
            "{} ({}): exceeded {MAX_CYCLES} cycles without done=1\n{}",
            case.op.name(),
            case.label,
            prev_diag
        ))
    }

    fn check_state(
        &self,
        case: &PhysTestCase,
        edge: usize,
        prev_diag: &str,
    ) -> Result<(), String> {
        let got_pc = sample_bus(&self.sim, &self.board.tile.outputs["pc_reg.q"]) as u16;
        let got_done = sample_bus(&self.sim, &self.board.tile.outputs["done_reg.q"]) != 0;
        if got_pc != self.stepper.pc || got_done != self.stepper.done {
            if !prev_diag.is_empty() {
                eprintln!("--- PREVIOUS EDGE ---\n{prev_diag}");
            }
            eprintln!("--- CURRENT EDGE ---\n{}", format_diag(&self.sim, &self.board, edge));
            return Err(format!(
                "{} ({}) edge {edge}: state mismatch: physical(pc={got_pc}, done={got_done}) != sim(pc={}, done={})",
                case.op.name(),
                case.label,
                self.stepper.pc,
                self.stepper.done
            ));
        }
        for reg in 0..16 {
            let got0 = read_rf_reg(&self.sim, &self.board, reg);
            let got1 = read_rf_reg_copy1(&self.sim, &self.board, reg);
            let want = self.stepper.regs[reg];
            if got0 != want || got1 != want {
                if !prev_diag.is_empty() {
                    eprintln!("--- PREVIOUS EDGE ---\n{prev_diag}");
                }
                eprintln!("--- CURRENT EDGE ---\n{}", format_diag(&self.sim, &self.board, edge));
                return Err(format!(
                    "{} ({}) edge {edge}: r{reg} mismatch: copy0={got0:#010x} copy1={got1:#010x} != sim={want:#010x} (pc={got_pc})",
                    case.op.name(),
                    case.label
                ));
            }
        }
        Ok(())
    }
}

/// Synthesize the FPU board via `AutoBoardPlanner`, load it into `mc-tick`, and physically verify
/// ALL 8 IEEE-754 operations + edge cases with cycle-by-cycle parity!
pub fn verify_physical_suite(
    board: PlannedBoard,
    rom: FpuRom,
    period_gt: u64,
    smoke: bool,
) -> Result<Vec<PhysVecResult>, String> {
    let mut fpu = PhysicalFpu::load(board, rom, period_gt)?;
    let mut suite = full_physical_suite();
    if smoke {
        // Exercise each opcode and both transitions of the shared read mux.
        suite = vec![
            suite[0], suite[8], suite[10], suite[14],
            suite[18], suite[26], suite[28], suite[32],
        ];
    }
    let mut results = Vec::with_capacity(suite.len());
    println!(
        "\n{:<5} {:<26} {:>10} {:>10} {:>10} {:>10} {:>4} {:>5} {:>8}",
        "OP", "CASE", "A", "B", "PHYS_Y", "REF_Y", "ULP", "CYC", "TIME"
    );
    for case in suite {
        let res = fpu.run_case(case)?;
        println!(
            "{:<5} {:<26} {:#010x} {:#010x} {:#010x} {:#010x} {:>4} {:>5} {:>6.2}s",
            res.case.op.name(),
            res.case.label,
            res.case.a,
            res.case.b,
            res.got,
            res.expected,
            res.ulp,
            res.cycles,
            res.elapsed.as_secs_f64()
        );
        let _ = std::io::Write::flush(&mut std::io::stdout());
        results.push(res);
    }
    let total_cycles: usize = results.iter().map(|r| r.cycles).sum();
    println!(
        "\nALL {} IEEE-754 physical mc-tick vectors PASSED ({total_cycles} total cycles verified cycle-by-cycle at {} gt/cycle)!",
        results.len(),
        period_gt
    );
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::{build_fpu_board, DEFAULT_PERIOD_GT};
    use nucleation_hdl::PlanObjective;

    #[test]
    fn dual_read_planes_share_every_write() {
        use nucleation_hdl::hardware::straight_ram::straight_register_file;
        for (bits, width) in [(2, 8), (4, 32), (5, 64)] {
            let t = straight_register_file(bits, width).unwrap();
            let mut s = simulate(&t.build, 500).unwrap();
            s.sim.discard_recording();
            let count = 1u64 << bits;
            let mask = u64::MAX >> (64 - width);
            for pass in [0, mask] {
                let data = |i: u64| (i.wrapping_mul(0x9e3779b97f4a7c15) ^ pass) & mask;
                for i in 0..count {
                    drive_bus(&mut s, &t, "write_addr", i);
                    drive_bus(&mut s, &t, "data", data(i));
                    drive_bus(&mut s, &t, "enable", 1);
                    s.run_gt(70);
                    drive_bus(&mut s, &t, "clk", 1);
                    s.run_gt(80);
                    drive_bus(&mut s, &t, "clk", 0);
                    s.run_gt(30);
                }
                drive_bus(&mut s, &t, "enable", 0);
                drive_bus(&mut s, &t, "data", !data(count - 1) & mask);
                drive_bus(&mut s, &t, "clk", 1);
                s.run_gt(80);
                drive_bus(&mut s, &t, "clk", 0);
                for i in 0..count {
                    let j = count - i - 1;
                    drive_bus(&mut s, &t, "read_addr0", i);
                    drive_bus(&mut s, &t, "read_addr1", j);
                    s.run_gt(100);
                    assert_eq!(sample_bus(&s, &t.outputs["q0"]), data(i), "port 0 word {i}");
                    assert_eq!(sample_bus(&s, &t.outputs["q1"]), data(j), "port 1 word {j}");
                }
            }
        }
    }

    /// Fast physical smoke test: synthesize FPU via AutoBoardPlanner and physically verify
    /// `1.5 + 2.25 = 3.75` cycle-by-cycle in `mc-tick`.
    #[test]
    fn fpu_physical_smoke_fadd() {
        let (board, rom) = build_fpu_board(PlanObjective::Speed).expect("AutoBoardPlanner failed");
        assert_eq!(board.drc_issues.len(), 0);
        let mut fpu = PhysicalFpu::load(board, rom, DEFAULT_PERIOD_GT as u64)
            .expect("mc-tick load failed");
        let res = fpu
            .run_case(PhysTestCase {
                label: "1.5 + 2.25 (smoke)",
                op: Op::FAdd,
                a: 1.5f32.to_bits(),
                b: 2.25f32.to_bits(),
            })
            .expect("physical FADD smoke test failed");
        assert_eq!(res.got, 3.75f32.to_bits());
        assert_eq!(res.ulp, 0);
    }
}
