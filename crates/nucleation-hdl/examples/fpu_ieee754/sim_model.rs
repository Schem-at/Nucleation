//! Cycle-accurate hardware emulator and exhaustive IEEE-754 compliance verifier
//! for the 32-bit microcoded `binary32` FPU.

use crate::isa::{BrCond, Instr, Op, Opcode};
use crate::microcode::{FpuRom, QNAN_F32};

/// Result of running one FPU operation to `HALT`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SimResult {
    /// IEEE-754 `binary32` result latched on `HALT`.
    pub y: u32,
    /// Number of clock cycles executed (including the `HALT` cycle).
    pub cycles: usize,
}

/// Architectural state stepper matching the physical FPU hardware cycle-by-cycle
/// (including `pc_reg`, `done_reg`, `y_reg`, and persistent `rf` across soft resets).
#[derive(Debug, Clone)]
pub struct FpuStepper {
    /// 10-bit micro-PC (`pc_reg.q`).
    pub pc: u16,
    /// Latched halt/done flag (`done_reg.q`).
    pub done: bool,
    /// Latched IEEE-754 result (`y_reg.q`).
    pub y: u32,
    /// 16x32 architectural register file (`rf`; `regs[0]` hardwired `0`).
    pub regs: [u32; 16],
    /// Cycles executed since last reset.
    pub cycles: usize,
}

impl FpuStepper {
    /// Create a freshly powered-on FPU state (`pc=0, done=false, y=0, regs=[0; 16]`).
    #[allow(dead_code)]
    pub fn new() -> Self {
        Self {
            pc: 0,
            done: false,
            y: 0,
            regs: [0u32; 16],
            cycles: 0,
        }
    }

    /// Soft-reset `pc_reg` and `done_reg` (matching physical `ctl_hub.reset`), preserving `rf` and `y_reg`.
    #[allow(dead_code)]
    pub fn reset(&mut self) {
        self.pc = 0;
        self.done = false;
        self.cycles = 0;
    }

    /// Advance one rising clock edge. Returns `(written_rd, written_val)` if `rf` wrote a non-r0 register.
    #[allow(dead_code)]
    pub fn step(&mut self, rom: &FpuRom, op: Op, a: u32, b: u32) -> Option<(u8, u32)> {
        if self.done {
            return None;
        }
        let word = rom.urom[self.pc as usize];
        let ins = Instr::decode(word);
        self.cycles += 1;

        let v1 = self.regs[ins.rs1 as usize];
        let v2 = self.regs[ins.rs2 as usize];
        let rhs = if ins.use_imm { ins.imm10 as u32 } else { v2 };
        let mut next_pc = ((self.pc as usize) + 1) & 0x3FF;
        let mut wb: Option<(u8, u32)> = None;

        match ins.opcode {
            Opcode::Add => wb = Some((ins.rd, v1.wrapping_add(rhs))),
            Opcode::Sub => wb = Some((ins.rd, v1.wrapping_sub(rhs))),
            Opcode::Sltu => wb = Some((ins.rd, u32::from(v1 < rhs))),
            Opcode::Xor => wb = Some((ins.rd, v1 ^ rhs)),
            Opcode::And => wb = Some((ins.rd, v1 & rhs)),
            Opcode::Or => wb = Some((ins.rd, v1 | rhs)),
            Opcode::Sll => wb = Some((ins.rd, v1.wrapping_shl(rhs & 31))),
            Opcode::Srl => wb = Some((ins.rd, v1.wrapping_shr(rhs & 31))),
            Opcode::Sra => wb = Some((ins.rd, ((v1 as i32).wrapping_shr(rhs & 31)) as u32)),
            Opcode::Mul => wb = Some((ins.rd, v1.wrapping_mul(v2))),
            Opcode::Clz => wb = Some((ins.rd, v1.leading_zeros())),
            Opcode::Ldc => {
                let addr = (v1.wrapping_add(ins.imm10 as u32) & 0xFF) as usize;
                let val = rom.crom.get(addr).copied().unwrap_or(0);
                wb = Some((ins.rd, val));
            }
            Opcode::Inp => {
                let val = match ins.imm10 & 3 {
                    0 => a,
                    1 => b,
                    2 => op as u32,
                    _ => 0,
                };
                wb = Some((ins.rd, val));
            }
            Opcode::Br => {
                let taken = match ins.br_cond {
                    BrCond::Eq => v1 == v2,
                    BrCond::Ne => v1 != v2,
                    BrCond::Ltu => v1 < v2,
                    BrCond::Geu => v1 >= v2,
                };
                if taken {
                    next_pc = ins.imm10 as usize;
                }
            }
            Opcode::Jal => {
                wb = Some((ins.rd, (((self.pc as usize) + 1) & 0x3FF) as u32));
                next_pc = if ins.use_imm {
                    (v1 & 0x3FF) as usize
                } else {
                    ins.imm10 as usize
                };
            }
            Opcode::Halt => {
                self.y = v1;
                self.done = true;
                return None;
            }
        }

        let mut written = None;
        if let Some((rd, val)) = wb {
            if rd != 0 {
                self.regs[rd as usize] = val;
                written = Some((rd, val));
            }
        }
        self.pc = next_pc as u16;
        written
    }
}

/// Cycle-accurate behavioral model of the physical microcoded FPU datapath.
#[derive(Debug, Clone)]
pub struct FpuSim {
    rom: FpuRom,
}

impl FpuSim {
    /// Construct an emulator from an assembled `FpuRom`.
    pub fn new(rom: FpuRom) -> Self {
        Self { rom }
    }

    /// Borrow the underlying ROMs.
    #[allow(dead_code)]
    pub fn rom(&self) -> &FpuRom {
        &self.rom
    }

    /// Execute one FPU operation `(op, a, b)` from `PC = 0` until `HALT`.
    pub fn run(&self, op: Op, a: u32, b: u32) -> SimResult {
        const MAX_CYCLES: usize = 4096;
        let mut regs = [0u32; 16];
        let mut pc: usize = 0;
        let mut cycles: usize = 0;

        loop {
            assert!(
                cycles < MAX_CYCLES,
                "FPU exceeded {MAX_CYCLES} cycles on {}({a:#010x}, {b:#010x}) at pc={pc}",
                op.name()
            );
            let word = self.rom.urom[pc];
            let ins = Instr::decode(word);
            cycles += 1;

            let v1 = regs[ins.rs1 as usize];
            let v2 = regs[ins.rs2 as usize];
            let rhs = if ins.use_imm { ins.imm10 as u32 } else { v2 };
            let mut next_pc = (pc + 1) & 0x3FF;
            let mut wb: Option<(u8, u32)> = None;

            match ins.opcode {
                Opcode::Add => wb = Some((ins.rd, v1.wrapping_add(rhs))),
                Opcode::Sub => wb = Some((ins.rd, v1.wrapping_sub(rhs))),
                Opcode::Sltu => wb = Some((ins.rd, u32::from(v1 < rhs))),
                Opcode::Xor => wb = Some((ins.rd, v1 ^ rhs)),
                Opcode::And => wb = Some((ins.rd, v1 & rhs)),
                Opcode::Or => wb = Some((ins.rd, v1 | rhs)),
                Opcode::Sll => wb = Some((ins.rd, v1.wrapping_shl(rhs & 31))),
                Opcode::Srl => wb = Some((ins.rd, v1.wrapping_shr(rhs & 31))),
                Opcode::Sra => wb = Some((ins.rd, ((v1 as i32).wrapping_shr(rhs & 31)) as u32)),
                Opcode::Mul => wb = Some((ins.rd, v1.wrapping_mul(v2))),
                Opcode::Clz => wb = Some((ins.rd, v1.leading_zeros())),
                Opcode::Ldc => {
                    let addr = (v1.wrapping_add(ins.imm10 as u32) & 0xFF) as usize;
                    let val = self.rom.crom.get(addr).copied().unwrap_or(0);
                    wb = Some((ins.rd, val));
                }
                Opcode::Inp => {
                    let val = match ins.imm10 & 3 {
                        0 => a,
                        1 => b,
                        2 => op as u32,
                        _ => 0,
                    };
                    wb = Some((ins.rd, val));
                }
                Opcode::Br => {
                    let taken = match ins.br_cond {
                        BrCond::Eq => v1 == v2,
                        BrCond::Ne => v1 != v2,
                        BrCond::Ltu => v1 < v2,
                        BrCond::Geu => v1 >= v2,
                    };
                    if taken {
                        next_pc = ins.imm10 as usize;
                    }
                }
                Opcode::Jal => {
                    wb = Some((ins.rd, ((pc + 1) & 0x3FF) as u32));
                    next_pc = if ins.use_imm {
                        (v1 & 0x3FF) as usize
                    } else {
                        ins.imm10 as usize
                    };
                }
                Opcode::Halt => {
                    return SimResult { y: v1, cycles };
                }
            }

            if let Some((rd, val)) = wb {
                if rd != 0 {
                    regs[rd as usize] = val;
                }
            }
            pc = next_pc;
        }
    }
}

/// Compliance & cycle benchmark summary for one operation.
#[derive(Debug, Clone)]
pub struct OpStats {
    /// Operation tested.
    pub op: Op,
    /// Total test vectors evaluated.
    pub total: usize,
    /// Count of exact 0-ULP matches.
    pub exact_zero_ulp: usize,
    /// Maximum ULP error observed.
    pub max_ulp: u64,
    /// Maximum allowed ULP error (`0` for arithmetic, `1` for transcendentals).
    pub ulp_limit: u64,
    /// Number of vectors exceeding `ulp_limit` or failing special-case checks.
    pub failures: usize,
    /// First failing vector `(a, b, got, expected, ulp)`, if any.
    pub first_failure: Option<(u32, u32, u32, u32, u64)>,
    /// Minimum cycle count observed.
    pub min_cycles: usize,
    /// Average cycle count across all vectors.
    pub avg_cycles: f64,
    /// Maximum cycle count observed.
    pub max_cycles: usize,
}

/// Deterministic XorShift64* PRNG for reproducible test vectors.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn next_u32(&mut self) -> u32 {
        (self.next_u64() >> 32) as u32
    }
}

/// Monotonic signed-magnitude ordering for IEEE-754 `binary32` (finite & Inf).
fn f32_ord(bits: u32) -> i64 {
    let mag = (bits & 0x7FFF_FFFF) as i64;
    if (bits & 0x8000_0000) != 0 {
        -mag
    } else {
        mag
    }
}

/// Reference IEEE-754 `binary32` bit pattern for any of the 8 operations.
pub fn reference_bits(op: Op, a: u32, b: u32) -> u32 {
    let fa = f32::from_bits(a);
    let fb = f32::from_bits(b);
    let res = match op {
        Op::FAdd => fa + fb,
        Op::FSub => fa - fb,
        Op::FMul => fa * fb,
        Op::FDiv => fa / fb,
        Op::FExp => (fa as f64).exp() as f32,
        Op::FLog => (fa as f64).ln() as f32,
        Op::FSin => (fa as f64).sin() as f32,
        Op::FCos => (fa as f64).cos() as f32,
    };
    if res.is_nan() {
        QNAN_F32
    } else {
        res.to_bits()
    }
}

/// Compute ULP error (`(ulp, ok, expected_bits)`).
pub fn check_vector(op: Op, a: u32, b: u32, got: u32) -> (u64, bool, u32) {
    let exp = reference_bits(op, a, b);
    let exp_is_nan = (exp & 0x7FFF_FFFF) > 0x7F80_0000;
    let got_is_nan = (got & 0x7FFF_FFFF) > 0x7F80_0000;

    if exp_is_nan {
        let ok = got == QNAN_F32;
        return (if ok { 0 } else { u64::MAX }, ok, exp);
    }
    if got_is_nan {
        return (u64::MAX, false, exp);
    }

    match op {
        Op::FAdd | Op::FSub | Op::FMul | Op::FDiv => {
            if got == exp {
                (0, true, exp)
            } else {
                let ulp = f32_ord(got).abs_diff(f32_ord(exp)).max(1);
                (ulp, false, exp)
            }
        }
        Op::FExp | Op::FLog | Op::FSin | Op::FCos => {
            // Exact sign checks for special zero/Inf identities
            let abs_a = a & 0x7FFF_FFFF;
            if matches!(op, Op::FSin) && abs_a == 0 {
                let ok = got == a;
                return (if ok { 0 } else { u64::MAX }, ok, exp);
            }
            if matches!(op, Op::FLog) && a == 0x3F80_0000 {
                let ok = got == 0x0000_0000;
                return (if ok { 0 } else { u64::MAX }, ok, exp);
            }
            if matches!(op, Op::FExp) && a == 0xFF80_0000 {
                let ok = got == 0x0000_0000;
                return (if ok { 0 } else { u64::MAX }, ok, exp);
            }
            // Exact Inf check when reference is +/-Inf (also disallow got=Inf when exp is finite > 1 ULP away)
            let ulp = f32_ord(got).abs_diff(f32_ord(exp));
            let ok = ulp <= 1 && ((exp & 0x7FFF_FFFF) != 0x7F80_0000 || got == exp);
            (ulp, ok, exp)
        }
    }
}

/// Curated IEEE-754 edge-case bit patterns (specials, subnormals, boundaries, ties).
fn edge_values() -> Vec<u32> {
    vec![
        0x0000_0000, // +0.0
        0x8000_0000, // -0.0
        0x0000_0001, // +min subnormal (2^-149)
        0x8000_0001, // -min subnormal
        0x0000_0002, // +2*2^-149
        0x0000_0003,
        0x003F_FFFF,
        0x0040_0000, // 2^-127
        0x007F_FFFE,
        0x007F_FFFF, // max subnormal
        0x807F_FFFF, // -max subnormal
        0x0080_0000, // min normal (2^-126)
        0x8080_0000, // -min normal
        0x0080_0001,
        0x3300_0000, // 2^-25
        0xB300_0000, // -2^-25
        0x3300_0001,
        0xB300_0001,
        0x3380_0000, // 2^-24
        0xB380_0000, // -2^-24
        0x3400_0000, // 2^-23
        0xB400_0000, // -2^-23
        0x3980_0000, // 2^-12
        0x3980_0001,
        0x3E80_0000, // 0.25
        0xBE80_0000, // -0.25
        0x3EB1_7217, // ln(2)/2 - ulp
        0x3EB1_7218, // ln(2)/2
        0x3F00_0000, // 0.5
        0xBF00_0000, // -0.5
        0x3F35_04F3, // sqrt(2)/2
        0x3F7F_FFFE, // 1.0 - 2 ulp
        0x3F7F_FFFF, // 1.0 - 1 ulp
        0x3F80_0000, // 1.0
        0xBF80_0000, // -1.0
        0x3F80_0001, // 1.0 + 1 ulp
        0x3F80_0002, // 1.0 + 2 ulp
        0x3FB5_04F3, // sqrt(2)
        0x3FB5_04F4, // sqrt(2) + ulp
        0x3FC0_0000, // 1.5
        0x3FC9_0FDB, // pi/2
        0x4000_0000, // 2.0
        0xC000_0000, // -2.0
        0x4040_0000, // 3.0
        0x4049_0FDB, // pi
        0x40C9_0FDB, // 2*pi
        0x42B1_7217, // exp max finite
        0x42B1_7218, // exp min Inf
        0xC2AE_AC4F, // exp normal/subnormal boundary (~-87.3365)
        0xC2AE_AC50,
        0xC2CF_F1B4, // exp min nonzero subnormal (-103.97208)
        0xC2CF_F1B5, // exp max zero
        0x4992_2254, // Kahan near-pi/2 multiple
        0x4B7F_0B45, // Kahan near-pi/2 multiple
        0x4E46_39D9, // Kahan near-pi/2 multiple
        0x5536_707D, // Kahan near-pi/2 multiple
        0x5922_AA66, // Kahan near-pi/2 multiple
        0x6E8E_0510, // Kahan near-pi/2 multiple
        0x7E08_E296, // Kahan near-pi/2 multiple
        0x7F7F_FFFE, // f32::MAX - 1 ulp
        0x7F7F_FFFF, // f32::MAX
        0xFF7F_FFFF, // -f32::MAX
        0x7F80_0000, // +Inf
        0xFF80_0000, // -Inf
        0x7F80_0001, // sNaN
        0x7FC0_0000, // qNaN
        0x7FFF_FFFF, // payload NaN
        0xFFC0_0001, // negative qNaN
    ]
}

/// Generate a thorough compliance test suite for one operation (`random_count` random + targeted vectors).
fn build_vectors(op: Op, random_count: usize) -> Vec<(u32, u32)> {
    let edges = edge_values();
    let mut vecs = Vec::with_capacity(random_count + 8192);
    let mut rng =
        Rng::new(0xF00D_CAFE_1234_5678 ^ ((op as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15)));

    match op {
        Op::FAdd | Op::FSub | Op::FMul | Op::FDiv => {
            // Complete Cartesian product of all edge cases!
            for &a in &edges {
                for &b in &edges {
                    vecs.push((a, b));
                }
            }
            // Targeted close-exponent & subnormal pairs
            for _ in 0..(random_count / 4) {
                let exp_a = (rng.next_u32() % 256) as u32;
                let diff = (rng.next_u32() % 35) as i32 - 17;
                let exp_b = (exp_a as i32 + diff).clamp(0, 255) as u32;
                let sa = (rng.next_u32() & 1) << 31;
                let sb = (rng.next_u32() & 1) << 31;
                let fa = rng.next_u32() & 0x007F_FFFF;
                let fb = rng.next_u32() & 0x007F_FFFF;
                vecs.push((sa | (exp_a << 23) | fa, sb | (exp_b << 23) | fb));
            }
            // Targeted RNE tie pairs (mantissas ending in 0/1/half-ULP patterns)
            for _ in 0..(random_count / 8) {
                let exp_a = 100 + (rng.next_u32() % 50);
                let shift = rng.next_u32() % 26;
                let exp_b = exp_a.saturating_sub(shift);
                let sa = (rng.next_u32() & 1) << 31;
                let sb = (rng.next_u32() & 1) << 31;
                let fa = (rng.next_u32() & 0x007F_FFF0) | (rng.next_u32() & 3);
                let fb = (rng.next_u32() & 1) << 22; // exact half-bit
                vecs.push((sa | (exp_a << 23) | fa, sb | (exp_b << 23) | fb));
            }
            // Uniform random 32-bit bit patterns
            for _ in 0..random_count {
                vecs.push((rng.next_u32(), rng.next_u32()));
            }
        }
        Op::FExp => {
            for &a in &edges {
                vecs.push((a, 0));
            }
            // Dense sweep across gradual underflow subnormal band (-104.0 .. -87.0)
            for i in 0..4000u32 {
                let x = -104.0f32 + (i as f32) * (17.0 / 4000.0);
                vecs.push((x.to_bits(), 0));
            }
            // Dense sweep around 0, +-ln(2)/2, +-0.25, overflow boundary
            for d in -500..=500i32 {
                vecs.push((0x42B1_7217u32.wrapping_add(d as u32), 0));
                vecs.push((0xC2CF_F1B4u32.wrapping_add(d as u32), 0));
                vecs.push((0x3EB1_7218u32.wrapping_add(d as u32), 0));
                vecs.push((0xBEB1_7218u32.wrapping_add(d as u32), 0));
                vecs.push((0x3E80_0000u32.wrapping_add(d as u32), 0));
                vecs.push((0x3300_0000u32.wrapping_add(d as u32), 0));
                vecs.push((0xB300_0000u32.wrapping_add(d as u32), 0));
            }
            // Uniform random floats in active range [-105, +90] + full bit-space random
            for _ in 0..(random_count / 2) {
                let u = (rng.next_u32() as f64) / (u32::MAX as f64);
                let x = (-105.0 + 195.0 * u) as f32;
                vecs.push((x.to_bits(), 0));
            }
            for _ in 0..(random_count / 2) {
                vecs.push((rng.next_u32(), 0));
            }
        }
        Op::FLog => {
            for &a in &edges {
                vecs.push((a, 0));
            }
            // Exact powers of 2 from 2^-149 to 2^127
            for b in 0..23u32 {
                vecs.push((1u32 << b, 0));
            }
            for e in 1..255u32 {
                vecs.push((e << 23, 0));
            }
            // Dense neighborhood of 1.0, sqrt(2), sqrt(2)/2, and subnormals
            for d in -1024..=1024i32 {
                vecs.push((0x3F80_0000u32.wrapping_add(d as u32), 0));
                vecs.push((0x3FB5_04F3u32.wrapping_add(d as u32), 0));
                vecs.push((0x3F35_04F3u32.wrapping_add(d as u32), 0));
            }
            for i in 1..=2048u32 {
                vecs.push((i, 0)); // smallest subnormals
                vecs.push((0x007F_FFFF - i, 0)); // largest subnormals
            }
            // Random positive floats covering ALL exponents (subnormal..f32::MAX) + some negative/special
            for _ in 0..(random_count * 9 / 10) {
                vecs.push((rng.next_u32() & 0x7FFF_FFFF, 0));
            }
            for _ in 0..(random_count / 10) {
                vecs.push((rng.next_u32(), 0));
            }
        }
        Op::FSin | Op::FCos => {
            for &a in &edges {
                vecs.push((a, 0));
            }
            // Dense sweep in [-4*pi, 4*pi]
            for i in 0..4096 {
                let x = -4.0 * std::f32::consts::PI
                    + (i as f32) * (8.0 * std::f32::consts::PI / 4096.0);
                vecs.push((x.to_bits(), 0));
            }
            // Multiples of pi/2 and neighbors across small, medium, and huge scales
            for k in [
                1.0f64,
                2.0,
                3.0,
                4.0,
                100.0,
                10000.0,
                1e7,
                1e12,
                1e20,
                1e30,
                1e37,
                2.0f64.powi(100),
                2.0f64.powi(125),
            ] {
                let base = ((k * std::f64::consts::FRAC_PI_2) as f32).to_bits();
                for d in -8..=8i32 {
                    let b = base.wrapping_add(d as u32);
                    if (b & 0x7FFF_FFFF) < 0x7F80_0000 {
                        vecs.push((b, 0));
                        vecs.push((b ^ 0x8000_0000, 0));
                    }
                }
            }
            // Random floats across EVERY exponent band (small, normal, huge up to f32::MAX)
            for _ in 0..random_count {
                vecs.push((rng.next_u32(), 0));
            }
        }
    }
    vecs
}

/// Run compliance & cycle-count verification for one operation.
pub fn verify_op(sim: &FpuSim, op: Op, random_count: usize) -> OpStats {
    let vecs = build_vectors(op, random_count);
    let ulp_limit = match op {
        Op::FAdd | Op::FSub | Op::FMul | Op::FDiv => 0,
        Op::FExp | Op::FLog | Op::FSin | Op::FCos => 1,
    };

    let mut exact_zero_ulp = 0usize;
    let mut max_ulp = 0u64;
    let mut failures = 0usize;
    let mut first_failure = None;
    let mut min_cycles = usize::MAX;
    let mut max_cycles = 0usize;
    let mut total_cycles = 0usize;

    for &(a, b) in &vecs {
        let res = sim.run(op, a, b);
        min_cycles = min_cycles.min(res.cycles);
        max_cycles = max_cycles.max(res.cycles);
        total_cycles += res.cycles;

        let (ulp, ok, exp) = check_vector(op, a, b, res.y);
        if ok && ulp == 0 {
            exact_zero_ulp += 1;
        }
        if ulp != u64::MAX {
            max_ulp = max_ulp.max(ulp);
        }
        if !ok {
            failures += 1;
            if first_failure.is_none() {
                first_failure = Some((a, b, res.y, exp, ulp));
            }
        }
    }

    OpStats {
        op,
        total: vecs.len(),
        exact_zero_ulp,
        max_ulp,
        ulp_limit,
        failures,
        first_failure,
        min_cycles,
        avg_cycles: total_cycles as f64 / vecs.len() as f64,
        max_cycles,
    }
}

/// Run compliance & cycle-count verification across all 8 operations.
pub fn verify_all_ops(sim: &FpuSim, random_count_per_op: usize) -> Vec<OpStats> {
    Op::ALL
        .iter()
        .map(|&op| verify_op(sim, op, random_count_per_op))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::isa::{MAX_CROM_WORDS, MAX_UROM_WORDS};
    use crate::microcode::build_fpu_rom;

    #[test]
    fn alignment_cutoff_and_half_ulp() {
        let sim = FpuSim::new(build_fpu_rom());
        for exp in 25u32..=254 {
            for gap in 23..=26.min(exp) {
                for fa in [0, 1, 0x7fffff] {
                    for fb in [0, 1, 0x7fffff] {
                        let a = exp << 23 | fa;
                        let b = (exp - gap) << 23 | fb;
                        for (x,y) in [(a,b),(b,a)] {
                            for op in [Op::FAdd, Op::FSub] {
                                assert_eq!(sim.run(op,x,y).y,reference_bits(op,x,y));
                            }
                        }
                    }
                }
            }
        }
        assert!(sim.run(Op::FAdd, 1f32.to_bits(), 1).cycles < 30);
        assert!(sim.run(Op::FDiv, 1f32.to_bits(), 2f32.to_bits()).cycles < 80);
    }

    #[test]
    fn rom_fits_hardware_budget() {
        let rom = build_fpu_rom();
        println!(
            "uROM words: {} / {} (target <= 768), cROM words: {} / {}",
            rom.urom.len(),
            MAX_UROM_WORDS,
            rom.crom.len(),
            MAX_CROM_WORDS
        );
        assert!(rom.urom.len() <= 768);
        assert!(rom.crom.len() <= MAX_CROM_WORDS);
    }

    #[test]
    fn isa_encode_decode_roundtrip() {
        for op in 0..16u8 {
            for cond in 0..4u8 {
                let ins = Instr {
                    opcode: Opcode::from_u8(op),
                    rd: (op * 3 + cond) & 0xF,
                    rs1: (op * 5 + 1) & 0xF,
                    rs2: (op * 7 + 2) & 0xF,
                    imm10: ((op as u16) * 61 + (cond as u16) * 7) & 0x3FF,
                    use_imm: (cond & 1) != 0,
                    br_cond: BrCond::from_u8(cond),
                };
                let word = ins.encode();
                assert_eq!(word >> 29, 0, "reserved bits [31:29] must be zero");
                assert_eq!(Instr::decode(word), ins);
            }
        }
    }

    #[test]
    fn explicit_ieee754_edge_cases() {
        let sim = FpuSim::new(build_fpu_rom());
        let p0 = 0x0000_0000u32;
        let m0 = 0x8000_0000u32;
        let p1 = 1.0f32.to_bits();
        let m1 = (-1.0f32).to_bits();
        let pinf = 0x7F80_0000u32;
        let minf = 0xFF80_0000u32;
        let snan = 0x7F80_0001u32;
        let qnan = QNAN_F32;

        // Signed-zero rules
        assert_eq!(sim.run(Op::FAdd, m0, m0).y, m0);
        assert_eq!(sim.run(Op::FAdd, p0, m0).y, p0);
        assert_eq!(sim.run(Op::FAdd, m0, p0).y, p0);
        assert_eq!(sim.run(Op::FSub, m0, p0).y, m0);
        assert_eq!(sim.run(Op::FSub, m0, m0).y, p0);
        assert_eq!(sim.run(Op::FAdd, m1, p1).y, p0); // (-x) + (+x) = +0
        assert_eq!(sim.run(Op::FMul, m0, m0).y, p0);
        assert_eq!(sim.run(Op::FMul, m0, p1).y, m0);
        assert_eq!(sim.run(Op::FDiv, p1, m0).y, minf);
        assert_eq!(sim.run(Op::FDiv, m0, m1).y, p0);

        // Invalid ops & NaNs -> canonical qNaN
        assert_eq!(sim.run(Op::FSub, pinf, pinf).y, qnan);
        assert_eq!(sim.run(Op::FAdd, pinf, minf).y, qnan);
        assert_eq!(sim.run(Op::FMul, p0, pinf).y, qnan);
        assert_eq!(sim.run(Op::FDiv, p0, p0).y, qnan);
        assert_eq!(sim.run(Op::FDiv, pinf, pinf).y, qnan);
        assert_eq!(sim.run(Op::FAdd, snan, p1).y, qnan);
        assert_eq!(sim.run(Op::FMul, p1, 0xFFFF_FFFF).y, qnan);

        // RNE ties-to-even & boundary carry-outs
        assert_eq!(sim.run(Op::FAdd, p1, 0x3380_0000).y, p1); // 1.0 + 2^-24 -> tie to even (1.0)
        assert_eq!(
            sim.run(Op::FAdd, 0x3F80_0001, 0x3380_0000).y,
            0x3F80_0002
        ); // odd tie rounds up
        assert_eq!(sim.run(Op::FAdd, 0x007F_FFFF, 0x0000_0001).y, 0x0080_0000); // subnormal -> min normal
        assert_eq!(sim.run(Op::FMul, 0x0000_0001, 0x3F00_0000).y, p0); // 0.5 * 2^-149 tie to 0
        assert_eq!(sim.run(Op::FMul, 0x0000_0003, 0x3F00_0000).y, 0x0000_0002); // 1.5 * 2^-149 tie to even (2)
        assert_eq!(sim.run(Op::FMul, 0x7F7F_FFFF, 0x3F80_0001).y, pinf); // max finite rounds to +Inf

        // Transcendental special cases
        assert_eq!(sim.run(Op::FExp, p0, 0).y, p1);
        assert_eq!(sim.run(Op::FExp, m0, 0).y, p1);
        assert_eq!(sim.run(Op::FExp, pinf, 0).y, pinf);
        assert_eq!(sim.run(Op::FExp, minf, 0).y, p0);
        assert_eq!(sim.run(Op::FExp, snan, 0).y, qnan);
        assert_eq!(sim.run(Op::FExp, 88.72284f32.to_bits(), 0).y, pinf);
        assert_eq!(sim.run(Op::FExp, (-104.0f32).to_bits(), 0).y, p0);
        // Gradual underflow subnormal output
        let exp_sub = sim.run(Op::FExp, (-95.0f32).to_bits(), 0).y;
        assert!(exp_sub > 0 && exp_sub < 0x0080_0000);
        assert!(check_vector(Op::FExp, (-95.0f32).to_bits(), 0, exp_sub).1);

        assert_eq!(sim.run(Op::FLog, p0, 0).y, minf);
        assert_eq!(sim.run(Op::FLog, m0, 0).y, minf);
        assert_eq!(sim.run(Op::FLog, m1, 0).y, qnan);
        assert_eq!(sim.run(Op::FLog, minf, 0).y, qnan);
        assert_eq!(sim.run(Op::FLog, p1, 0).y, p0);
        assert_eq!(sim.run(Op::FLog, pinf, 0).y, pinf);
        assert_eq!(sim.run(Op::FLog, snan, 0).y, qnan);
        assert!(check_vector(Op::FLog, 0x0000_0001, 0, sim.run(Op::FLog, 0x0000_0001, 0).y).1);
        assert!(check_vector(Op::FLog, 0x3F80_0001, 0, sim.run(Op::FLog, 0x3F80_0001, 0).y).1);

        assert_eq!(sim.run(Op::FSin, p0, 0).y, p0);
        assert_eq!(sim.run(Op::FSin, m0, 0).y, m0);
        assert_eq!(sim.run(Op::FCos, p0, 0).y, p1);
        assert_eq!(sim.run(Op::FCos, m0, 0).y, p1);
        assert_eq!(sim.run(Op::FSin, pinf, 0).y, qnan);
        assert_eq!(sim.run(Op::FSin, minf, 0).y, qnan);
        assert_eq!(sim.run(Op::FCos, pinf, 0).y, qnan);
        assert_eq!(sim.run(Op::FCos, minf, 0).y, qnan);
        assert_eq!(sim.run(Op::FSin, snan, 0).y, qnan);
        assert_eq!(sim.run(Op::FCos, snan, 0).y, qnan);
        assert_eq!(sim.run(Op::FSin, 0x0000_0123, 0).y, 0x0000_0123);
        assert_eq!(sim.run(Op::FCos, 0x0000_0123, 0).y, p1);

        // Huge-argument Payne-Hanek trig accuracy (<= 1 ULP all the way to f32::MAX!)
        for x in [1e10f32, 1e20, 2.0f32.powi(100), f32::MAX, -f32::MAX] {
            let xb = x.to_bits();
            let ys = sim.run(Op::FSin, xb, 0).y;
            let yc = sim.run(Op::FCos, xb, 0).y;
            assert!(
                check_vector(Op::FSin, xb, 0, ys).1,
                "FSIN({x:e}) failed: got={ys:#010x}"
            );
            assert!(
                check_vector(Op::FCos, xb, 0, yc).1,
                "FCOS({x:e}) failed: got={yc:#010x}"
            );
        }
    }

    #[test]
    fn full_ieee754_compliance_all_8_ops() {
        let rom = build_fpu_rom();
        println!(
            "\n=== Microcoded IEEE-754 binary32 FPU Compliance ===\n\
             uROM: {} words (<= 768 target, <= 1024 max) | cROM: {} words (<= 256 max)",
            rom.urom.len(),
            rom.crom.len()
        );
        let sim = FpuSim::new(rom);
        let stats = verify_all_ops(&sim, 100_000);

        println!(
            "{:<6} {:>9} {:>8} {:>9} {:>9} {:>8} {:>8} {:>8}",
            "OP", "VECTORS", "MAX_ULP", "0-ULP %", "FAILS", "MIN_CYC", "AVG_CYC", "MAX_CYC"
        );
        for s in &stats {
            let pct0 = 100.0 * (s.exact_zero_ulp as f64) / (s.total as f64);
            println!(
                "{:<6} {:>9} {:>8} {:>8.3}% {:>9} {:>8} {:>8.1} {:>8}",
                s.op.name(),
                s.total,
                s.max_ulp,
                pct0,
                s.failures,
                s.min_cycles,
                s.avg_cycles,
                s.max_cycles
            );
            if let Some((a, b, got, exp, ulp)) = s.first_failure {
                panic!(
                    "{} FAILED ({} failures): a={a:#010x} ({}), b={b:#010x} ({}), got={got:#010x} ({}), exp={exp:#010x} ({}), ulp={ulp}",
                    s.op.name(),
                    s.failures,
                    f32::from_bits(a),
                    f32::from_bits(b),
                    f32::from_bits(got),
                    f32::from_bits(exp),
                );
            }
            assert!(
                s.max_ulp <= s.ulp_limit,
                "{} max_ulp {} > limit {}",
                s.op.name(),
                s.max_ulp,
                s.ulp_limit
            );
        }
    }
}
