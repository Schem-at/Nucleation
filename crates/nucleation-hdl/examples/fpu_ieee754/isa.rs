//! 32-bit microcoded IEEE-754 `binary32` FPU ISA, encoder/decoder, and label-resolving assembler.
//!
//! # Instruction Word Layout (32 bits)
//! - `[3:0]`   `opcode`  (4 bits, 0..=15)
//! - `[7:4]`   `rd`      (4 bits, 0..=15; `r0` is hardwired to 0)
//! - `[11:8]`  `rs1`     (4 bits, 0..=15)
//! - `[15:12]` `rs2`     (4 bits, 0..=15)
//! - `[25:16]` `imm10`   (10 bits, 0..=1023; zero-extended ALU/shift/LDC imm or branch/JAL target)
//! - `[26]`    `use_imm` (1 bit: select `imm10` instead of `rs2`; for `JAL`, selects `JR rs1`)
//! - `[28:27]` `br_cond` (2 bits: `0=EQ, 1=NE, 2=LTU, 3=GEU`)
//! - `[31:29]` reserved  (0)

use std::collections::HashMap;

/// Maximum microcode ROM size (4 x 256-word `Memory::rom` banks, 10-bit PC).
pub const MAX_UROM_WORDS: usize = 1024;

/// Maximum constant ROM size (1 x 256-word `Memory::rom` bank, 8-bit address).
pub const MAX_CROM_WORDS: usize = 256;

/// External FPU operation selector (`op` port, 0..=7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Op {
    /// IEEE-754 `binary32` addition (`a + b`).
    FAdd = 0,
    /// IEEE-754 `binary32` subtraction (`a - b`).
    FSub = 1,
    /// IEEE-754 `binary32` multiplication (`a * b`).
    FMul = 2,
    /// IEEE-754 `binary32` division (`a / b`).
    FDiv = 3,
    /// Exponential (`exp(a)`).
    FExp = 4,
    /// Natural logarithm (`ln(a)`).
    FLog = 5,
    /// Sine (`sin(a)`).
    FSin = 6,
    /// Cosine (`cos(a)`).
    FCos = 7,
}

impl Op {
    /// All 8 supported FPU operations in opcode order.
    pub const ALL: [Op; 8] = [
        Op::FAdd,
        Op::FSub,
        Op::FMul,
        Op::FDiv,
        Op::FExp,
        Op::FLog,
        Op::FSin,
        Op::FCos,
    ];

    /// Short display name for tables and logs.
    pub const fn name(self) -> &'static str {
        match self {
            Op::FAdd => "FADD",
            Op::FSub => "FSUB",
            Op::FMul => "FMUL",
            Op::FDiv => "FDIV",
            Op::FExp => "FEXP",
            Op::FLog => "FLOG",
            Op::FSin => "FSIN",
            Op::FCos => "FCOS",
        }
    }
}

/// 4-bit micro-instruction opcode (`bits [3:0]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Opcode {
    /// `rd = rs1.wrapping_add(rhs)`
    Add = 0,
    /// `rd = rs1.wrapping_sub(rhs)`
    Sub = 1,
    /// `rd = u32::from(rs1 < rhs)` (unsigned borrow from `CarryCancelAdder::alu(33)` SUB)
    Sltu = 2,
    /// `rd = rs1 ^ rhs`
    Xor = 3,
    /// `rd = rs1 & rhs`
    And = 4,
    /// `rd = rs1 | rhs`
    Or = 5,
    /// `rd = rs1 << (rhs & 31)`
    Sll = 6,
    /// `rd = rs1 >> (rhs & 31)` (logical)
    Srl = 7,
    /// `rd = ((rs1 as i32) >> (rhs & 31)) as u32` (arithmetic)
    Sra = 8,
    /// `rd = rs1.wrapping_mul(rs2)` (`Mul32` low 32-bit product)
    Mul = 9,
    /// `rd = rs1.leading_zeros()` (`Clz32`, 0..=32)
    Clz = 10,
    /// `rd = crom[(rs1.wrapping_add(imm10) & 0xFF) as usize]`
    Ldc = 11,
    /// `rd = input_port(imm10 & 3)` (`0=a, 1=b, 2=op`)
    Inp = 12,
    /// Conditional branch on `(rs1, rs2)` with `br_cond` to `imm10`.
    Br = 13,
    /// If `use_imm == 0`: `JAL rd, imm10`; if `use_imm == 1`: `JR rs1` (optional link in `rd`).
    Jal = 14,
    /// Latch `y = rs1` and assert `done`.
    Halt = 15,
}

impl Opcode {
    /// Decode 4-bit opcode nibble.
    pub const fn from_u8(v: u8) -> Self {
        match v & 0xF {
            0 => Opcode::Add,
            1 => Opcode::Sub,
            2 => Opcode::Sltu,
            3 => Opcode::Xor,
            4 => Opcode::And,
            5 => Opcode::Or,
            6 => Opcode::Sll,
            7 => Opcode::Srl,
            8 => Opcode::Sra,
            9 => Opcode::Mul,
            10 => Opcode::Clz,
            11 => Opcode::Ldc,
            12 => Opcode::Inp,
            13 => Opcode::Br,
            14 => Opcode::Jal,
            _ => Opcode::Halt,
        }
    }
}

/// 2-bit branch condition (`bits [28:27]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum BrCond {
    /// Branch if `rs1 == rs2`.
    Eq = 0,
    /// Branch if `rs1 != rs2`.
    Ne = 1,
    /// Branch if `rs1 < rs2` (unsigned).
    Ltu = 2,
    /// Branch if `rs1 >= rs2` (unsigned).
    Geu = 3,
}

impl BrCond {
    /// Decode 2-bit branch condition.
    pub const fn from_u8(v: u8) -> Self {
        match v & 0x3 {
            0 => BrCond::Eq,
            1 => BrCond::Ne,
            2 => BrCond::Ltu,
            _ => BrCond::Geu,
        }
    }
}

/// Decoded 32-bit micro-instruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Instr {
    /// Operation code (`bits [3:0]`).
    pub opcode: Opcode,
    /// Destination register (`bits [7:4]`).
    pub rd: u8,
    /// Source register 1 (`bits [11:8]`).
    pub rs1: u8,
    /// Source register 2 (`bits [15:12]`).
    pub rs2: u8,
    /// 10-bit immediate or branch/jump target (`bits [25:16]`).
    pub imm10: u16,
    /// Use `imm10` instead of `rs2` (`bit [26]`; for `Jal`, selects `JR`).
    pub use_imm: bool,
    /// Branch condition (`bits [28:27]`).
    pub br_cond: BrCond,
}

impl Instr {
    /// Encode into the fixed 32-bit micro-instruction word.
    pub const fn encode(self) -> u32 {
        ((self.opcode as u32) & 0xF)
            | (((self.rd as u32) & 0xF) << 4)
            | (((self.rs1 as u32) & 0xF) << 8)
            | (((self.rs2 as u32) & 0xF) << 12)
            | (((self.imm10 as u32) & 0x3FF) << 16)
            | ((self.use_imm as u32) << 26)
            | (((self.br_cond as u32) & 0x3) << 27)
    }

    /// Decode a 32-bit micro-instruction word.
    pub const fn decode(word: u32) -> Self {
        Self {
            opcode: Opcode::from_u8((word & 0xF) as u8),
            rd: ((word >> 4) & 0xF) as u8,
            rs1: ((word >> 8) & 0xF) as u8,
            rs2: ((word >> 12) & 0xF) as u8,
            imm10: ((word >> 16) & 0x3FF) as u16,
            use_imm: ((word >> 26) & 1) != 0,
            br_cond: BrCond::from_u8(((word >> 27) & 0x3) as u8),
        }
    }
}

/// Register constants (`r0`..=`r15`).
pub mod reg {
    /// Hardwired zero register (writes ignored).
    pub const R0: u8 = 0;
    /// General-purpose register 1.
    pub const R1: u8 = 1;
    /// General-purpose register 2.
    pub const R2: u8 = 2;
    /// General-purpose register 3.
    pub const R3: u8 = 3;
    /// General-purpose register 4.
    pub const R4: u8 = 4;
    /// General-purpose register 5.
    pub const R5: u8 = 5;
    /// General-purpose register 6.
    pub const R6: u8 = 6;
    /// General-purpose register 7.
    pub const R7: u8 = 7;
    /// General-purpose register 8.
    pub const R8: u8 = 8;
    /// General-purpose register 9.
    pub const R9: u8 = 9;
    /// General-purpose register 10.
    pub const R10: u8 = 10;
    /// General-purpose register 11.
    pub const R11: u8 = 11;
    /// General-purpose register 12.
    pub const R12: u8 = 12;
    /// General-purpose register 13.
    pub const R13: u8 = 13;
    /// General-purpose register 14.
    pub const R14: u8 = 14;
    /// General-purpose register 15 (primary link register).
    pub const R15: u8 = 15;
}

/// Tiny two-pass microcode assembler with automatic constant-ROM deduplication and label resolution.
pub struct Asm {
    insns: Vec<Instr>,
    fixups: Vec<(usize, String)>,
    labels: HashMap<String, usize>,
    crom: Vec<u32>,
    crom_map: HashMap<u32, u8>,
}

impl Asm {
    /// Create an empty assembler.
    pub fn new() -> Self {
        Self {
            insns: Vec::new(),
            fixups: Vec::new(),
            labels: HashMap::new(),
            crom: Vec::new(),
            crom_map: HashMap::new(),
        }
    }

    /// Address of the next instruction.
    pub fn pc(&self) -> u16 {
        self.insns.len() as u16
    }

    /// Define a label at the current instruction PC.
    pub fn label(&mut self, name: &str) {
        let pc = self.insns.len();
        if self.labels.insert(name.to_string(), pc).is_some() {
            panic!("duplicate microcode label: {name}");
        }
    }

    /// Intern a single 32-bit constant into `crom` and return its 8-bit index.
    pub fn const_u32(&mut self, val: u32) -> u8 {
        if let Some(&idx) = self.crom_map.get(&val) {
            return idx;
        }
        let idx = self.crom.len();
        assert!(
            idx < MAX_CROM_WORDS,
            "cROM overflow (> {MAX_CROM_WORDS} words)"
        );
        self.crom.push(val);
        let idx8 = idx as u8;
        self.crom_map.insert(val, idx8);
        idx8
    }

    /// Append a contiguous table of 32-bit constants into `crom` and return its base 8-bit index.
    pub fn const_table(&mut self, words: &[u32]) -> u8 {
        let base = self.crom.len();
        assert!(
            base + words.len() <= MAX_CROM_WORDS,
            "cROM overflow (> {MAX_CROM_WORDS} words)"
        );
        for (i, &w) in words.iter().enumerate() {
            self.crom.push(w);
            self.crom_map.entry(w).or_insert((base + i) as u8);
        }
        base as u8
    }

    fn emit(&mut self, insn: Instr) {
        assert!(insn.rd < 16 && insn.rs1 < 16 && insn.rs2 < 16);
        assert!(insn.imm10 < 1024);
        self.insns.push(insn);
    }

    fn emit_rr(&mut self, opcode: Opcode, rd: u8, rs1: u8, rs2: u8) {
        self.emit(Instr {
            opcode,
            rd,
            rs1,
            rs2,
            imm10: 0,
            use_imm: false,
            br_cond: BrCond::Eq,
        });
    }

    fn emit_ri(&mut self, opcode: Opcode, rd: u8, rs1: u8, imm10: u16) {
        self.emit(Instr {
            opcode,
            rd,
            rs1,
            rs2: 0,
            imm10,
            use_imm: true,
            br_cond: BrCond::Eq,
        });
    }

    /// `rd = rs1 + rs2`
    pub fn add(&mut self, rd: u8, rs1: u8, rs2: u8) {
        self.emit_rr(Opcode::Add, rd, rs1, rs2);
    }

    /// `rd = rs1 + imm10`
    pub fn addi(&mut self, rd: u8, rs1: u8, imm10: u16) {
        self.emit_ri(Opcode::Add, rd, rs1, imm10);
    }

    /// `rd = rs1 - rs2`
    pub fn sub(&mut self, rd: u8, rs1: u8, rs2: u8) {
        self.emit_rr(Opcode::Sub, rd, rs1, rs2);
    }

    /// `rd = rs1 - imm10`
    pub fn subi(&mut self, rd: u8, rs1: u8, imm10: u16) {
        self.emit_ri(Opcode::Sub, rd, rs1, imm10);
    }

    /// `rd = (rs1 < rs2) ? 1 : 0` (unsigned)
    pub fn sltu(&mut self, rd: u8, rs1: u8, rs2: u8) {
        self.emit_rr(Opcode::Sltu, rd, rs1, rs2);
    }

    /// `rd = (rs1 < imm10) ? 1 : 0` (unsigned)
    #[allow(dead_code)]
    pub fn sltui(&mut self, rd: u8, rs1: u8, imm10: u16) {
        self.emit_ri(Opcode::Sltu, rd, rs1, imm10);
    }

    /// `rd = rs1 ^ rs2`
    pub fn xor(&mut self, rd: u8, rs1: u8, rs2: u8) {
        self.emit_rr(Opcode::Xor, rd, rs1, rs2);
    }

    /// `rd = rs1 ^ imm10`
    #[allow(dead_code)]
    pub fn xori(&mut self, rd: u8, rs1: u8, imm10: u16) {
        self.emit_ri(Opcode::Xor, rd, rs1, imm10);
    }

    /// `rd = rs1 & rs2`
    pub fn and(&mut self, rd: u8, rs1: u8, rs2: u8) {
        self.emit_rr(Opcode::And, rd, rs1, rs2);
    }

    /// `rd = rs1 & imm10`
    pub fn andi(&mut self, rd: u8, rs1: u8, imm10: u16) {
        self.emit_ri(Opcode::And, rd, rs1, imm10);
    }

    /// `rd = rs1 | rs2`
    pub fn or(&mut self, rd: u8, rs1: u8, rs2: u8) {
        self.emit_rr(Opcode::Or, rd, rs1, rs2);
    }

    /// `rd = rs1 | imm10`
    pub fn ori(&mut self, rd: u8, rs1: u8, imm10: u16) {
        self.emit_ri(Opcode::Or, rd, rs1, imm10);
    }

    /// `rd = rs1 << (rs2 & 31)`
    pub fn sll(&mut self, rd: u8, rs1: u8, rs2: u8) {
        self.emit_rr(Opcode::Sll, rd, rs1, rs2);
    }

    /// `rd = rs1 << (imm & 31)`
    pub fn slli(&mut self, rd: u8, rs1: u8, sh: u16) {
        assert!(sh < 32);
        self.emit_ri(Opcode::Sll, rd, rs1, sh);
    }

    /// `rd = rs1 >> (rs2 & 31)` (logical)
    pub fn srl(&mut self, rd: u8, rs1: u8, rs2: u8) {
        self.emit_rr(Opcode::Srl, rd, rs1, rs2);
    }

    /// `rd = rs1 >> (imm & 31)` (logical)
    pub fn srli(&mut self, rd: u8, rs1: u8, sh: u16) {
        assert!(sh < 32);
        self.emit_ri(Opcode::Srl, rd, rs1, sh);
    }

    /// `rd = (rs1 as i32 >> (rs2 & 31)) as u32` (arithmetic)
    #[allow(dead_code)]
    pub fn sra(&mut self, rd: u8, rs1: u8, rs2: u8) {
        self.emit_rr(Opcode::Sra, rd, rs1, rs2);
    }

    /// `rd = (rs1 as i32 >> (imm & 31)) as u32` (arithmetic)
    pub fn srai(&mut self, rd: u8, rs1: u8, sh: u16) {
        assert!(sh < 32);
        self.emit_ri(Opcode::Sra, rd, rs1, sh);
    }

    /// `rd = rs1.wrapping_mul(rs2)`
    pub fn mul(&mut self, rd: u8, rs1: u8, rs2: u8) {
        self.emit_rr(Opcode::Mul, rd, rs1, rs2);
    }

    /// `rd = rs1.leading_zeros()`
    pub fn clz(&mut self, rd: u8, rs1: u8) {
        self.emit_rr(Opcode::Clz, rd, rs1, 0);
    }

    /// `rd = crom[(rs1 + imm8) & 0xFF]`
    pub fn ldc(&mut self, rd: u8, rs1: u8, imm8: u8) {
        self.emit_ri(Opcode::Ldc, rd, rs1, imm8 as u16);
    }

    /// Intern `val` into `crom` and emit `LDC rd, r0, idx`.
    pub fn ldc_val(&mut self, rd: u8, val: u32) {
        let idx = self.const_u32(val);
        self.ldc(rd, reg::R0, idx);
    }

    /// `rd = input_port(sel)` (`0=a, 1=b, 2=op`).
    pub fn inp(&mut self, rd: u8, sel: u8) {
        assert!(sel < 4);
        self.emit_ri(Opcode::Inp, rd, 0, sel as u16);
    }

    /// Conditional branch on `(rs1, rs2)` to label.
    pub fn br(&mut self, cond: BrCond, rs1: u8, rs2: u8, target: &str) {
        let pc = self.insns.len();
        self.fixups.push((pc, target.to_string()));
        self.emit(Instr {
            opcode: Opcode::Br,
            rd: 0,
            rs1,
            rs2,
            imm10: 0,
            use_imm: false,
            br_cond: cond,
        });
    }

    /// Branch if `rs1 == rs2`.
    pub fn beq(&mut self, rs1: u8, rs2: u8, target: &str) {
        self.br(BrCond::Eq, rs1, rs2, target);
    }

    /// Branch if `rs1 != rs2`.
    pub fn bne(&mut self, rs1: u8, rs2: u8, target: &str) {
        self.br(BrCond::Ne, rs1, rs2, target);
    }

    /// Branch if `rs1 < rs2` (unsigned).
    pub fn bltu(&mut self, rs1: u8, rs2: u8, target: &str) {
        self.br(BrCond::Ltu, rs1, rs2, target);
    }

    /// Branch if `rs1 >= rs2` (unsigned).
    pub fn bgeu(&mut self, rs1: u8, rs2: u8, target: &str) {
        self.br(BrCond::Geu, rs1, rs2, target);
    }

    /// Unconditional jump (`BEQ r0, r0, target`).
    pub fn jmp(&mut self, target: &str) {
        self.beq(reg::R0, reg::R0, target);
    }

    /// `rd = pc + 1; pc = target`.
    pub fn jal(&mut self, rd: u8, target: &str) {
        let pc = self.insns.len();
        self.fixups.push((pc, target.to_string()));
        self.emit(Instr {
            opcode: Opcode::Jal,
            rd,
            rs1: 0,
            rs2: 0,
            imm10: 0,
            use_imm: false,
            br_cond: BrCond::Eq,
        });
    }

    /// `pc = rs1 & 0x3FF` (encoded as `JAL r0, rs1` with `use_imm = true`).
    pub fn jr(&mut self, rs1: u8) {
        self.emit(Instr {
            opcode: Opcode::Jal,
            rd: reg::R0,
            rs1,
            rs2: 0,
            imm10: 0,
            use_imm: true,
            br_cond: BrCond::Eq,
        });
    }

    /// Halt execution and latch `y = rs1`.
    pub fn halt(&mut self, rs1: u8) {
        self.emit(Instr {
            opcode: Opcode::Halt,
            rd: 0,
            rs1,
            rs2: 0,
            imm10: 0,
            use_imm: false,
            br_cond: BrCond::Eq,
        });
    }

    // ---- Pseudo-instructions ----

    /// `rd = rs1` (`ADD rd, rs1, r0`).
    pub fn mov(&mut self, rd: u8, rs1: u8) {
        self.add(rd, rs1, reg::R0);
    }

    /// `rd = imm10` (`ADDI rd, r0, imm10`).
    pub fn li(&mut self, rd: u8, imm10: u16) {
        self.addi(rd, reg::R0, imm10);
    }

    /// `rd = 0 - rs1` (`SUB rd, r0, rs1`).
    pub fn neg(&mut self, rd: u8, rs1: u8) {
        self.sub(rd, reg::R0, rs1);
    }

    /// Resolve all branch/JAL labels and return `(urom, crom)`.
    pub fn finish(mut self) -> (Vec<u32>, Vec<u32>) {
        assert!(
            self.insns.len() <= MAX_UROM_WORDS,
            "uROM overflow: {} > {MAX_UROM_WORDS} words",
            self.insns.len()
        );
        for (pc, label) in self.fixups {
            let &target = self
                .labels
                .get(&label)
                .unwrap_or_else(|| panic!("undefined microcode label: {label}"));
            assert!(target < MAX_UROM_WORDS);
            self.insns[pc].imm10 = target as u16;
        }
        let urom = self.insns.into_iter().map(Instr::encode).collect();
        (urom, self.crom)
    }
}

impl Default for Asm {
    fn default() -> Self {
        Self::new()
    }
}
