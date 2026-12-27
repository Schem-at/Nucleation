//! Reverse-engineered runner, RV32I assembler/verifier, and benchmark for
//! StackDoubleFlow's **Bycl** 32-bit pipelined RV32I processor
//! (`bycl_riscv.schem`, `256×256×256`, `DataVersion=3700`, `930,934` blocks).
//!
//! ## Reverse-engineered hardware map
//! - **Clock loop**: 14-RT oscillator at `(180..181, 124, 101..106)` (~60 GT/cycle)
//! - **Clock pause/run lever**: `(183, 124, 103)` (`powered=true` = paused)
//! - **Single-step button**: `(182, 123, 99)`
//! - **Reset lever**: `(182, 123, 97)` (hold `true` for 1 cycle to reset `PC -> 0`)
//! - **Clear screen lever**: `(226, 144, 193)` (sign: `"clears the scream"`)
//! - **Unified 256×32-bit memory (`0x000..0x3FC`)**:
//!   - `bank = w / 32`, `row = w % 32`, `z = 76 - bank * 8`, `bx = 97 - row * 2`
//!   - `y_even = [144, 163, 182, 201][b / 8] + (b % 8) * 2`
//!   - `y = y_even + ((row + 1) % 2)`
//!   - Comparator-subtract latch at `(bx + 2, y, z)` (`OutputSignal = 2` or `0`),
//!     locked repeater at `(bx + 1, y_even + 1, z - 1)`, readout wire at
//!     `(bx + 2, y_even + 1, z - 1)`. Verified 0 mismatches across all 8,192 bits.
//! - **16×32-bit MMIO bank (`0xFFFF_FFC0..0xFFFF_FFFC`, `-64..-4`)**:
//!   - `IO[i]` lamp bar at `x = 113 + i * 4, z = 195` maps to byte address
//!     `0xFFFF_FFFC - i * 4` (`IO[0]` = `-4`, ..., `IO[14]` = `-60`, `IO[15]` = `-64`).
//!   - `0xFFFF_FFC0` (`-64`, `IO[15]`, `x=173 -> z=199`): 32-bit column pixel data
//!   - `0xFFFF_FFC4` (`-60`, `IO[14]`, `x=169 -> z=201`): 5-bit column index (`0..31`) + draw strobe
//! - **hyper-oly's 64×64 redstone lamp screen**: `x = 228, y = 146..209, z = 129..192`
//!   (32×32 logical pixels, each displayed as a 2×2 lamp block; `col 0` at `z=192..191`,
//!   `row 0` / bit 0 at `y=146..147`).
//!
//! Usage:
//!   cargo run --release -p mc-tick --features live-wire-plans --example bycl_riscv_bench -- \
//!     [path.schem] [mode: stock|fib] [ticks] [out_patched.schem]

use std::collections::HashMap;
use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Instant;

use mc_tick::inventory::{Inventory, ItemStack};
use mc_tick::{Bounds, Pos, Simulation, StateId, StopReason};

// --- Minimal zero-dependency Sponge v2 NBT reader/patcher ---

struct Nbt<'a> {
    data: &'a [u8],
    pos: usize,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
enum Tag {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    ByteArray(Vec<u8>),
    String(String),
    List(Vec<Tag>),
    Compound(HashMap<String, Tag>),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
}

impl Tag {
    fn as_i32(&self) -> Option<i32> {
        match *self {
            Tag::Byte(v) => Some(i32::from(v)),
            Tag::Short(v) => Some(i32::from(v)),
            Tag::Int(v) => Some(v),
            _ => None,
        }
    }
    fn as_str(&self) -> Option<&str> {
        match self {
            Tag::String(s) => Some(s.as_str()),
            _ => None,
        }
    }
    fn as_compound(&self) -> Option<&HashMap<String, Tag>> {
        match self {
            Tag::Compound(m) => Some(m),
            _ => None,
        }
    }
    fn as_list(&self) -> Option<&[Tag]> {
        match self {
            Tag::List(v) => Some(v.as_slice()),
            _ => None,
        }
    }
    fn as_int_array(&self) -> Option<&[i32]> {
        match self {
            Tag::IntArray(v) => Some(v.as_slice()),
            _ => None,
        }
    }
    fn type_id(&self) -> u8 {
        match self {
            Tag::Byte(_) => 1,
            Tag::Short(_) => 2,
            Tag::Int(_) => 3,
            Tag::Long(_) => 4,
            Tag::Float(_) => 5,
            Tag::Double(_) => 6,
            Tag::ByteArray(_) => 7,
            Tag::String(_) => 8,
            Tag::List(_) => 9,
            Tag::Compound(_) => 10,
            Tag::IntArray(_) => 11,
            Tag::LongArray(_) => 12,
        }
    }
}

impl<'a> Nbt<'a> {
    fn u8(&mut self) -> u8 {
        let v = self.data[self.pos];
        self.pos += 1;
        v
    }
    fn i16(&mut self) -> i16 {
        let v = i16::from_be_bytes([self.data[self.pos], self.data[self.pos + 1]]);
        self.pos += 2;
        v
    }
    fn i32(&mut self) -> i32 {
        let v = i32::from_be_bytes(self.data[self.pos..self.pos + 4].try_into().unwrap());
        self.pos += 4;
        v
    }
    fn i64(&mut self) -> i64 {
        let v = i64::from_be_bytes(self.data[self.pos..self.pos + 8].try_into().unwrap());
        self.pos += 8;
        v
    }
    fn string(&mut self) -> String {
        let len = u16::from_be_bytes([self.data[self.pos], self.data[self.pos + 1]]) as usize;
        self.pos += 2;
        let s = String::from_utf8_lossy(&self.data[self.pos..self.pos + len]).into_owned();
        self.pos += len;
        s
    }
    fn read_tag(&mut self, tid: u8) -> Tag {
        match tid {
            1 => Tag::Byte(self.u8() as i8),
            2 => Tag::Short(self.i16()),
            3 => Tag::Int(self.i32()),
            4 => Tag::Long(self.i64()),
            5 => Tag::Float(f32::from_bits(self.i32() as u32)),
            6 => Tag::Double(f64::from_bits(self.i64() as u64)),
            7 => {
                let n = self.i32().max(0) as usize;
                let v = self.data[self.pos..self.pos + n].to_vec();
                self.pos += n;
                Tag::ByteArray(v)
            }
            8 => Tag::String(self.string()),
            9 => {
                let et = self.u8();
                let n = self.i32().max(0) as usize;
                let mut v = Vec::with_capacity(n);
                for _ in 0..n {
                    v.push(self.read_tag(et));
                }
                Tag::List(v)
            }
            10 => {
                let mut m = HashMap::new();
                loop {
                    let t = self.u8();
                    if t == 0 {
                        break;
                    }
                    let k = self.string();
                    let v = self.read_tag(t);
                    m.insert(k, v);
                }
                Tag::Compound(m)
            }
            11 => {
                let n = self.i32().max(0) as usize;
                let mut v = Vec::with_capacity(n);
                for _ in 0..n {
                    v.push(self.i32());
                }
                Tag::IntArray(v)
            }
            12 => {
                let n = self.i32().max(0) as usize;
                let mut v = Vec::with_capacity(n);
                for _ in 0..n {
                    v.push(self.i64());
                }
                Tag::LongArray(v)
            }
            _ => panic!("unknown NBT tag {tid}"),
        }
    }
}

fn write_nbt_string(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u16).to_be_bytes());
    out.extend_from_slice(s.as_bytes());
}

fn write_nbt_tag(out: &mut Vec<u8>, tag: &Tag) {
    match tag {
        Tag::Byte(v) => out.push(*v as u8),
        Tag::Short(v) => out.extend_from_slice(&v.to_be_bytes()),
        Tag::Int(v) => out.extend_from_slice(&v.to_be_bytes()),
        Tag::Long(v) => out.extend_from_slice(&v.to_be_bytes()),
        Tag::Float(v) => out.extend_from_slice(&v.to_bits().to_be_bytes()),
        Tag::Double(v) => out.extend_from_slice(&v.to_bits().to_be_bytes()),
        Tag::ByteArray(v) => {
            out.extend_from_slice(&(v.len() as i32).to_be_bytes());
            out.extend_from_slice(v);
        }
        Tag::String(s) => write_nbt_string(out, s),
        Tag::List(v) => {
            let et = v.first().map(Tag::type_id).unwrap_or(0);
            out.push(et);
            out.extend_from_slice(&(v.len() as i32).to_be_bytes());
            for item in v {
                write_nbt_tag(out, item);
            }
        }
        Tag::Compound(m) => {
            for (k, v) in m {
                out.push(v.type_id());
                write_nbt_string(out, k);
                write_nbt_tag(out, v);
            }
            out.push(0);
        }
        Tag::IntArray(v) => {
            out.extend_from_slice(&(v.len() as i32).to_be_bytes());
            for x in v {
                out.extend_from_slice(&x.to_be_bytes());
            }
        }
        Tag::LongArray(v) => {
            out.extend_from_slice(&(v.len() as i32).to_be_bytes());
            for x in v {
                out.extend_from_slice(&x.to_be_bytes());
            }
        }
    }
}

fn encode_varint(out: &mut Vec<u8>, mut val: usize) {
    loop {
        let mut b = (val & 0x7F) as u8;
        val >>= 7;
        if val != 0 {
            b |= 0x80;
        }
        out.push(b);
        if val == 0 {
            break;
        }
    }
}

fn parse_items(list: &[Tag]) -> Vec<ItemStack> {
    let mut out = Vec::new();
    for t in list {
        let Some(m) = t.as_compound() else { continue };
        let id = m.get("id").and_then(Tag::as_str).unwrap_or("");
        let count = m
            .get("Count")
            .or_else(|| m.get("count"))
            .and_then(Tag::as_i32)
            .unwrap_or(0);
        let slot = m.get("Slot").and_then(Tag::as_i32).unwrap_or(0);
        if !id.is_empty() && count > 0 {
            out.push(ItemStack {
                slot: slot as u8,
                id: id.to_string(),
                count: count as u8,
                contents: None,
            });
        }
    }
    out
}

// --- Bycl hardware constants ---

const MEM_Y_GROUPS: [i32; 4] = [144, 163, 182, 201];
const CLK_LOCK_LEVER: Pos = Pos::new(183, 124, 103);
const STEP_BUTTON: Pos = Pos::new(182, 123, 99);
const RESET_LEVER: Pos = Pos::new(182, 123, 97);
const CLEAR_SCREEN_LEVER: Pos = Pos::new(226, 144, 193);

const DEBUG_PC_YS: [i32; 30] = [
    144, 146, 148, 150, 152, 154, 156, 158, 163, 165, 167, 169, 171, 173, 175, 177, 182, 184, 186,
    188, 190, 192, 194, 196, 201, 203, 205, 207, 209, 211,
];
const DEBUG_WB_YS: [i32; 32] = [
    149, 151, 153, 155, 157, 159, 161, 163, 168, 170, 172, 174, 176, 178, 180, 182, 187, 189, 191,
    193, 195, 197, 199, 201, 206, 208, 210, 212, 214, 216, 218, 220,
];
const IO_LAMP_YS: [i32; 32] = [
    145, 147, 149, 151, 153, 155, 157, 159, 164, 166, 168, 170, 172, 174, 176, 178, 183, 185, 187,
    189, 191, 193, 195, 197, 202, 204, 206, 208, 210, 212, 214, 216,
];

fn mem_cell_coords(word: usize, bit: usize) -> (Pos, Pos, Pos) {
    let bank = (word / 32) as i32;
    let row = (word % 32) as i32;
    let z = 76 - bank * 8;
    let bx = 97 - row * 2;
    let y_even = MEM_Y_GROUPS[bit / 8] + ((bit % 8) as i32) * 2;
    let y = y_even + ((row + 1) % 2);
    let comp = Pos::new(bx + 2, y, z);
    let wire = Pos::new(bx + 2, y_even + 1, z - 1);
    let rep = Pos::new(bx + 1, y_even + 1, z - 1);
    (comp, wire, rep)
}

fn read_mem_word(sim: &Simulation, word: usize) -> u32 {
    let mut val = 0u32;
    let outs = sim.comparator_outputs();
    for bit in 0..32 {
        let cp = mem_cell_coords(word, bit).0;
        if outs.get(&cp).copied().unwrap_or(0) > 0 {
            val |= 1 << bit;
        }
    }
    val
}

fn replace_power(desc: &str, new_power: &str) -> String {
    let base = desc.split('[').next().unwrap_or(desc);
    let parts = desc
        .trim_end_matches(']')
        .split_once('[')
        .map(|(_, p)| p.split(','))
        .into_iter()
        .flatten()
        .map(|kv| {
            if kv.starts_with("power=") {
                new_power
            } else {
                kv
            }
        })
        .collect::<Vec<_>>();
    format!("{base}[{}]", parts.join(","))
}

fn write_mem_word(sim: &mut Simulation, word: usize, val: u32) {
    let comp_on = sim
        .registry_mut()
        .intern("minecraft:comparator[facing=north,mode=subtract,powered=true]")
        .unwrap();
    let comp_off = sim
        .registry_mut()
        .intern("minecraft:comparator[facing=north,mode=subtract,powered=false]")
        .unwrap();
    let rep_on = sim
        .registry_mut()
        .intern("minecraft:repeater[delay=1,facing=west,locked=true,powered=true]")
        .unwrap();
    let rep_off = sim
        .registry_mut()
        .intern("minecraft:repeater[delay=1,facing=west,locked=true,powered=false]")
        .unwrap();
    for bit in 0..32 {
        let on = (val >> bit) & 1 != 0;
        let (cp, wp, rp) = mem_cell_coords(word, bit);
        sim.world_mut()
            .set(cp, if on { comp_on } else { comp_off });
        sim.set_comparator_output(cp, if on { 2 } else { 0 });
        let ws = sim.world().get(wp);
        let wdesc = sim.registry().descriptor(ws).unwrap_or("").to_string();
        if wdesc.starts_with("minecraft:redstone_wire[") {
            let updated = replace_power(&wdesc, if on { "power=15" } else { "power=0" });
            if let Ok(ns) = sim.registry_mut().intern(&updated) {
                sim.world_mut().set(wp, ns);
            }
        }
        let rs = sim.world().get(rp);
        let rdesc = sim.registry().descriptor(rs).unwrap_or("");
        if rdesc.starts_with("minecraft:repeater[") && rdesc.contains("locked=true") {
            sim.world_mut().set(rp, if on { rep_on } else { rep_off });
        }
    }
}

fn is_lamp_lit(sim: &Simulation, pos: Pos) -> bool {
    let s = sim.world().get(pos);
    sim.registry()
        .descriptor(s)
        .is_some_and(|d| d == "minecraft:redstone_lamp[lit=true]")
}

fn read_bar(sim: &Simulation, x: i32, z: i32, ys: &[i32]) -> u32 {
    let mut v = 0u32;
    for (i, &y) in ys.iter().enumerate() {
        if is_lamp_lit(sim, Pos::new(x, y, z)) {
            v |= 1 << i;
        }
    }
    v
}

fn read_screen(sim: &Simulation) -> [[bool; 64]; 64] {
    let mut fb = [[false; 64]; 64];
    for (row, cells) in fb.iter_mut().enumerate() {
        let y = 209 - row as i32;
        for (col, cell) in cells.iter_mut().enumerate() {
            let z = 192 - col as i32;
            *cell = is_lamp_lit(sim, Pos::new(228, y, z));
        }
    }
    fb
}

fn print_screen(fb: &[[bool; 64]; 64], trim_empty: bool) {
    let mut lit = 0usize;
    for (row, cells) in fb.iter().enumerate() {
        let line: String = cells
            .iter()
            .map(|&on| {
                if on {
                    lit += 1;
                    '#'
                } else {
                    '.'
                }
            })
            .collect();
        if !trim_empty || line.contains('#') {
            println!("  y={:3} {line}", 209 - row);
        }
    }
    println!("  (lit lamps: {lit}/4096)");
}

// --- RV32I assembler & reference emulator ---

fn r_type(f7: u32, rs2: u32, rs1: u32, f3: u32, rd: u32, op: u32) -> u32 {
    (f7 << 25) | (rs2 << 20) | (rs1 << 15) | (f3 << 12) | (rd << 7) | op
}
fn i_type(imm: i32, rs1: u32, f3: u32, rd: u32, op: u32) -> u32 {
    (((imm as u32) & 0xFFF) << 20) | (rs1 << 15) | (f3 << 12) | (rd << 7) | op
}
fn s_type(imm: i32, rs2: u32, rs1: u32, f3: u32) -> u32 {
    let im = (imm as u32) & 0xFFF;
    (((im >> 5) & 0x7F) << 25) | (rs2 << 20) | (rs1 << 15) | (f3 << 12) | ((im & 0x1F) << 7) | 0x23
}
fn b_type(off: i32, rs2: u32, rs1: u32, f3: u32) -> u32 {
    let im = off as u32;
    (((im >> 12) & 1) << 31)
        | (((im >> 5) & 0x3F) << 25)
        | (rs2 << 20)
        | (rs1 << 15)
        | (f3 << 12)
        | (((im >> 1) & 0xF) << 8)
        | (((im >> 11) & 1) << 7)
        | 0x63
}
fn j_type(off: i32, rd: u32) -> u32 {
    let im = off as u32;
    (((im >> 20) & 1) << 31)
        | (((im >> 1) & 0x3FF) << 21)
        | (((im >> 11) & 1) << 20)
        | (((im >> 12) & 0xFF) << 12)
        | (rd << 7)
        | 0x6F
}

fn addi(rd: u32, rs1: u32, imm: i32) -> u32 {
    i_type(imm, rs1, 0, rd, 0x13)
}
fn add(rd: u32, rs1: u32, rs2: u32) -> u32 {
    r_type(0, rs2, rs1, 0, rd, 0x33)
}
fn sll(rd: u32, rs1: u32, rs2: u32) -> u32 {
    r_type(0, rs2, rs1, 1, rd, 0x33)
}
fn sw(rs2: u32, rs1: u32, imm: i32) -> u32 {
    s_type(imm, rs2, rs1, 2)
}
fn bne(rs1: u32, rs2: u32, off: i32) -> u32 {
    b_type(off, rs2, rs1, 1)
}
fn jal(rd: u32, off: i32) -> u32 {
    j_type(off, rd)
}
fn nop() -> u32 {
    addi(0, 0, 0)
}

/// Real RV32I nested-loop Fibonacci bar-chart program!
/// - Outer loop runs 8 times computing F(1)..F(8) = [1, 1, 2, 3, 5, 8, 13, 21]
/// - Inner loop computes `mask = (1 << curr) - 1` via `mask = mask + mask + 1`
///   (pure `add`/`addi`/`bne`, avoiding Bycl's `sll` shamt[4] quirk on (v&0xF) in 1..=7)
/// - Draws each bar to hyper-oly's 64x64 screen at logical col `2 + i*3`
///   via `sw mask, -64(x0)` (`0xFFFF_FFC0`) and `sw col, -60(x0)` (`0xFFFF_FFC4`)
/// - Writes final `F(8)=21` to `IO[0]` (`0xFFFF_FFFC`) and `sum=54` to
///   `IO[1]` (`0xFFFF_FFF8`), then halts with `jal x0, 0`.
fn build_fib_barchart_program() -> Vec<u32> {
    let mut p = vec![
        // Drain saved pipeline state cleanly before starting
        nop(),
        nop(),
        nop(),
        nop(),
        // x1 = prev (0), x2 = curr (1), x3 = count (8), x4 = col (2), x5 = sum (0)
        addi(1, 0, 0),
        addi(2, 0, 1),
        addi(3, 0, 8),
        addi(4, 0, 2),
        addi(5, 0, 0),
        // outer_loop (idx = 9):
        //   x7 = 0, x9 = curr
        addi(7, 0, 0),
        addi(9, 2, 0),
        // inner_loop (idx = 11):
        //   x7 = x7 + x7 + 1; x9 -= 1; bne x9, x0, inner_loop
        add(7, 7, 7),
        addi(7, 7, 1),
        addi(9, 9, -1),
        bne(9, 0, -3 * 4), // idx 14 -> 11
        // Leave 2 slots after bne before MMIO store (Bycl's bne+2 store quirk)
        nop(),
        nop(),
        //   write screen_data = x7, screen_col = x4
        sw(7, 0, -64),
        nop(),
        sw(4, 0, -60),
        nop(),
        //   sum += curr
        add(5, 5, 2),
        //   next = prev + curr; prev = curr; curr = next
        add(8, 1, 2),
        addi(1, 2, 0),
        addi(2, 8, 0),
        //   col += 3; count -= 1; bne count, x0, outer_loop
        addi(4, 4, 3),
        addi(3, 3, -1),
        bne(3, 0, -18 * 4), // idx 27 -> 9
        nop(),
        nop(),
        // Store checksum outputs: IO[0] = prev (F(8)=21), IO[1] = sum (54)
        sw(1, 0, -4),
        nop(),
        sw(5, 0, -8),
        nop(),
        // Halt
        jal(0, 0),
        jal(0, 0),
    ];
    // Pad with jal(0,0) so pipeline never runs into stale stock code
    p.resize(40, jal(0, 0));
    p
}

struct RefRv32 {
    regs: [u32; 32],
    pc: u32,
    io: [u32; 16],
    screen_cols: [u32; 32],
    instrs: u64,
}

fn run_ref_rv32(prog: &[u32], max_steps: u64) -> RefRv32 {
    let mut st = RefRv32 {
        regs: [0; 32],
        pc: 0,
        io: [0; 16],
        screen_cols: [0; 32],
        instrs: 0,
    };
    let sext = |v: u32, b: u32| -> i32 {
        let s = 32 - b;
        ((v << s) as i32) >> s
    };
    for _ in 0..max_steps {
        let idx = (st.pc / 4) as usize;
        if idx >= prog.len() {
            break;
        }
        let ins = prog[idx];
        let op = ins & 0x7F;
        let rd = ((ins >> 7) & 0x1F) as usize;
        let f3 = (ins >> 12) & 0x7;
        let rs1 = ((ins >> 15) & 0x1F) as usize;
        let rs2 = ((ins >> 20) & 0x1F) as usize;
        let mut next_pc = st.pc.wrapping_add(4);
        match op {
            0x13 => {
                let imm = sext(ins >> 20, 12) as u32;
                let v = match f3 {
                    0 => st.regs[rs1].wrapping_add(imm),
                    _ => panic!("ref opimm f3={f3}"),
                };
                if rd != 0 {
                    st.regs[rd] = v;
                }
            }
            0x33 => {
                let v = match f3 {
                    0 => st.regs[rs1].wrapping_add(st.regs[rs2]),
                    1 => st.regs[rs1].wrapping_shl(st.regs[rs2] & 31),
                    _ => panic!("ref op f3={f3}"),
                };
                if rd != 0 {
                    st.regs[rd] = v;
                }
            }
            0x23 => {
                let imm = sext((((ins >> 25) & 0x7F) << 5) | ((ins >> 7) & 0x1F), 12) as u32;
                let addr = st.regs[rs1].wrapping_add(imm);
                let val = st.regs[rs2];
                if addr >= 0xFFFF_FFC0 && (addr & 3) == 0 {
                    let io_i = ((0xFFFF_FFFCu32.wrapping_sub(addr)) / 4) as usize;
                    st.io[io_i] = val;
                    if io_i == 14 {
                        let col = (val & 31) as usize;
                        st.screen_cols[col] = st.io[15];
                    }
                }
            }
            0x63 => {
                let imm = (((ins >> 31) & 1) << 12)
                    | (((ins >> 7) & 1) << 11)
                    | (((ins >> 25) & 0x3F) << 5)
                    | (((ins >> 8) & 0xF) << 1);
                let off = sext(imm, 13) as u32;
                if f3 == 1 && st.regs[rs1] != st.regs[rs2] {
                    next_pc = st.pc.wrapping_add(off);
                }
            }
            0x6F => {
                let imm = (((ins >> 31) & 1) << 20)
                    | (((ins >> 12) & 0xFF) << 12)
                    | (((ins >> 20) & 1) << 11)
                    | (((ins >> 21) & 0x3FF) << 1);
                let off = sext(imm, 21) as u32;
                if rd != 0 {
                    st.regs[rd] = st.pc.wrapping_add(4);
                }
                if off == 0 {
                    st.instrs += 1;
                    break;
                }
                next_pc = st.pc.wrapping_add(off);
            }
            _ => panic!("ref op {op:#x}"),
        }
        st.regs[0] = 0;
        st.pc = next_pc;
        st.instrs += 1;
    }
    st
}

fn ref_screen_fb(st: &RefRv32) -> [[bool; 64]; 64] {
    let mut fb = [[false; 64]; 64];
    for (lcol, &mask) in st.screen_cols.iter().enumerate().take(32) {
        for lrow in 0..32 {
            if (mask >> lrow) & 1 != 0 {
                for dy in 0..2 {
                    for dx in 0..2 {
                        let y_idx = 63 - (lrow * 2 + dy);
                        let x_idx = lcol * 2 + dx;
                        fb[y_idx][x_idx] = true;
                    }
                }
            }
        }
    }
    fb
}

fn disasm(ins: u32, pc: u32) -> String {
    let sext = |v: u32, b: u32| -> i32 {
        let s = 32 - b;
        ((v << s) as i32) >> s
    };
    if ins == 0 {
        return "0".to_string();
    }
    let op = ins & 0x7F;
    let rd = (ins >> 7) & 0x1F;
    let f3 = (ins >> 12) & 0x7;
    let rs1 = (ins >> 15) & 0x1F;
    let rs2 = (ins >> 20) & 0x1F;
    let f7 = (ins >> 25) & 0x7F;
    match op {
        0x37 => format!("lui x{rd}, {:#x}", ins & 0xFFFF_F000),
        0x17 => format!("auipc x{rd}, {:#x}", ins & 0xFFFF_F000),
        0x6F => {
            let imm = (((ins >> 31) & 1) << 20)
                | (((ins >> 12) & 0xFF) << 12)
                | (((ins >> 20) & 1) << 11)
                | (((ins >> 21) & 0x3FF) << 1);
            let off = sext(imm, 21);
            format!("jal x{rd}, {off:+} (->{:#x})", pc.wrapping_add(off as u32))
        }
        0x67 => format!("jalr x{rd}, {}(x{rs1})", sext(ins >> 20, 12)),
        0x63 => {
            let imm = (((ins >> 31) & 1) << 12)
                | (((ins >> 7) & 1) << 11)
                | (((ins >> 25) & 0x3F) << 5)
                | (((ins >> 8) & 0xF) << 1);
            let off = sext(imm, 13);
            let mn = match f3 {
                0 => "beq",
                1 => "bne",
                4 => "blt",
                5 => "bge",
                6 => "bltu",
                7 => "bgeu",
                _ => "b?",
            };
            format!("{mn} x{rs1}, x{rs2}, {off:+} (->{:#x})", pc.wrapping_add(off as u32))
        }
        0x03 => {
            let mn = match f3 {
                0 => "lb",
                1 => "lh",
                2 => "lw",
                4 => "lbu",
                5 => "lhu",
                _ => "l?",
            };
            format!("{mn} x{rd}, {}(x{rs1})", sext(ins >> 20, 12))
        }
        0x23 => {
            let imm = (((ins >> 25) & 0x7F) << 5) | ((ins >> 7) & 0x1F);
            let mn = match f3 {
                0 => "sb",
                1 => "sh",
                2 => "sw",
                _ => "s?",
            };
            format!("{mn} x{rs2}, {}(x{rs1})", sext(imm, 12))
        }
        0x13 => {
            let imm = sext(ins >> 20, 12);
            let sh = (ins >> 20) & 0x1F;
            match f3 {
                0 => format!("addi x{rd}, x{rs1}, {imm}"),
                2 => format!("slti x{rd}, x{rs1}, {imm}"),
                3 => format!("sltiu x{rd}, x{rs1}, {imm}"),
                4 => format!("xori x{rd}, x{rs1}, {imm}"),
                6 => format!("ori x{rd}, x{rs1}, {imm}"),
                7 => format!("andi x{rd}, x{rs1}, {imm}"),
                1 => format!("slli x{rd}, x{rs1}, {sh}"),
                5 => format!("{} x{rd}, x{rs1}, {sh}", if f7 != 0 { "srai" } else { "srli" }),
                _ => format!("opimm? {ins:#010x}"),
            }
        }
        0x33 => {
            let mn = match (f3, f7) {
                (0, 0) => "add",
                (0, 0x20) => "sub",
                (1, 0) => "sll",
                (2, 0) => "slt",
                (3, 0) => "sltu",
                (4, 0) => "xor",
                (5, 0) => "srl",
                (5, 0x20) => "sra",
                (6, 0) => "or",
                (7, 0) => "and",
                _ => "op?",
            };
            format!("{mn} x{rd}, x{rs1}, x{rs2}")
        }
        _ => format!("?? {ins:#010x}"),
    }
}

fn load_bycl(path: &str) -> (Simulation, Tag, String) {
    let t0 = Instant::now();
    let out = Command::new("gzip")
        .args(["-dc", path])
        .output()
        .expect("gzip -dc failed");
    assert!(out.status.success(), "gzip failed");
    let mut nbt = Nbt {
        data: &out.stdout,
        pos: 0,
    };
    let rt = nbt.u8();
    let rname = nbt.string();
    let root_tag = nbt.read_tag(rt);
    let root = root_tag.as_compound().expect("root compound");
    let sx = root["Width"].as_i32().unwrap();
    let sy = root["Height"].as_i32().unwrap();
    let sz = root["Length"].as_i32().unwrap();
    let dv = root.get("DataVersion").and_then(Tag::as_i32).unwrap_or(3700);
    let offset = root
        .get("Offset")
        .and_then(Tag::as_int_array)
        .map(|a| Pos::new(a[0], a[1], a[2]))
        .unwrap_or(Pos::new(0, 0, 0));
    let palette_map = root["Palette"].as_compound().expect("Palette");
    let mut palette = vec![String::new(); palette_map.len()];
    for (desc, idx_tag) in palette_map {
        let idx = idx_tag.as_i32().unwrap() as usize;
        if idx >= palette.len() {
            palette.resize(idx + 1, String::new());
        }
        palette[idx] = desc.clone();
    }
    let block_data = match &root["BlockData"] {
        Tag::ByteArray(b) => b.as_slice(),
        _ => panic!("BlockData not byte array"),
    };
    let bes = root
        .get("BlockEntities")
        .and_then(Tag::as_list)
        .unwrap_or(&[]);

    let bounds = Bounds::new(Pos::new(0, 120, 0), Pos::new(sx - 1, sy - 1, sz - 1));
    let mut sim = Simulation::new(bounds);
    sim.set_data_version(dv);
    sim.set_physics_origin(offset);
    let mut pal_ids = Vec::with_capacity(palette.len());
    let mut non_air = 0usize;
    {
        let (reg, world) = sim.registry_and_world_mut();
        for desc in &palette {
            let sid = if desc.is_empty() {
                StateId::AIR
            } else {
                reg.intern(desc)
                    .unwrap_or_else(|e| panic!("intern {desc}: {e:?}"))
            };
            pal_ids.push(sid);
        }
        let mut i = 0usize;
        let n = block_data.len();
        let wl = (sx as usize) * (sz as usize);
        let mut cell = 0usize;
        while i < n {
            let mut val = 0usize;
            let mut shift = 0u32;
            loop {
                let b = block_data[i];
                i += 1;
                val |= ((b & 0x7F) as usize) << shift;
                if (b & 0x80) == 0 {
                    break;
                }
                shift += 7;
            }
            let sid = pal_ids[val];
            if sid != StateId::AIR {
                let y = (cell / wl) as i32;
                let rem = cell % wl;
                let z = (rem / (sx as usize)) as i32;
                let x = (rem % (sx as usize)) as i32;
                if bounds.contains(Pos::new(x, y, z)) {
                    world.set(Pos::new(x, y, z), sid);
                    non_air += 1;
                }
            }
            cell += 1;
        }
    }
    for be_tag in bes {
        let Some(m) = be_tag.as_compound() else { continue };
        let Some(pos_arr) = m.get("Pos").and_then(Tag::as_int_array) else { continue };
        if pos_arr.len() < 3 {
            continue;
        }
        let p = Pos::new(pos_arr[0], pos_arr[1], pos_arr[2]);
        if !bounds.contains(p) {
            continue;
        }
        let id = m.get("Id").and_then(Tag::as_str).unwrap_or("");
        sim.mark_block_entity(p);
        if id == "minecraft:comparator" {
            let sig = m.get("OutputSignal").and_then(Tag::as_i32).unwrap_or(0) as u8;
            sim.set_comparator_output(p, sig);
        } else if let Some(slots) = mc_tick::vanilla::container_slots(id) {
            let stacks = m
                .get("Items")
                .and_then(Tag::as_list)
                .map(parse_items)
                .unwrap_or_default();
            for st in &stacks {
                for extra in mc_tick::vanilla::dispensable_states(&st.id) {
                    let _ = sim.registry_mut().intern(&extra);
                }
            }
            sim.set_inventory(
                p,
                Inventory {
                    slots,
                    stacks,
                    blocked_slots: 0,
                },
            );
        }
    }
    mc_tick::intern_companions(sim.registry_mut());
    {
        let mut table = std::mem::take(sim.behaviours_mut());
        mc_tick::register_all_at(sim.registry_mut(), &mut table, offset);
        *sim.behaviours_mut() = table;
    }
    if let Some(report) = sim.unknown_report() {
        println!("UNKNOWN BLOCKS REPORT:\n{report}");
    } else {
        println!("UNKNOWN BLOCKS REPORT: none (100% known!)");
    }
    {
        let (solidity, frictions, heights, webs) =
            mc_tick::vanilla::physics_tables(sim.registry());
        sim.set_physics_tables(solidity, frictions, heights, webs);
        let (water_kinds, bubble_kinds) = mc_tick::vanilla::fluid_tables(sim.registry());
        sim.set_fluid_tables(water_kinds, bubble_kinds);
        let lava = mc_tick::vanilla::lava_table(sim.registry());
        sim.set_lava_table(lava);
        let (rails, conductors) = mc_tick::vanilla::rail_tables(sim.registry());
        sim.set_rail_tables(rails, conductors);
    }
    sim.set_sim_bounds(Some(bounds));
    sim.discard_recording();
    println!(
        "Loaded {path}: {non_air} non-air blocks, DV={dv}, palette={} in {:.1} ms",
        sim.registry().len(),
        t0.elapsed().as_secs_f64() * 1000.0
    );
    (sim, root_tag, rname)
}

fn export_patched_schem(out_path: &str, rname: &str, mut root_tag: Tag, sim: &Simulation) {
    let t0 = Instant::now();
    let Tag::Compound(ref mut root) = root_tag else { panic!() };
    let sx = root["Width"].as_i32().unwrap() as usize;
    let sy = root["Height"].as_i32().unwrap() as usize;
    let sz = root["Length"].as_i32().unwrap() as usize;
    let mut pal_map = match root.get_mut("Palette") {
        Some(Tag::Compound(m)) => std::mem::take(m),
        _ => panic!(),
    };
    let mut next_id = pal_map
        .values()
        .filter_map(Tag::as_i32)
        .max()
        .unwrap_or(0)
        + 1;
    let mut pal_get_or_insert = |desc: &str| -> usize {
        if let Some(t) = pal_map.get(desc) {
            t.as_i32().unwrap() as usize
        } else {
            let id = next_id;
            next_id += 1;
            pal_map.insert(desc.to_string(), Tag::Int(id));
            id as usize
        }
    };
    // Patch BlockData varints for modified memory cells (256 * 32 * 3 positions max)
    let mut overrides: HashMap<(i32, i32, i32), usize> = HashMap::new();
    let mut comp_overrides: HashMap<(i32, i32, i32), i32> = HashMap::new();
    let reg = sim.registry();
    let world = sim.world();
    let outs = sim.comparator_outputs();
    for w in 0..256 {
        for b in 0..32 {
            let (cp, wp, rp) = mem_cell_coords(w, b);
            for p in [cp, wp, rp] {
                if let Some(d) = reg.descriptor(world.get(p)) {
                    overrides.insert((p.x, p.y, p.z), pal_get_or_insert(d));
                }
            }
            if let Some(&sig) = outs.get(&cp) {
                comp_overrides.insert((cp.x, cp.y, cp.z), i32::from(sig));
            }
        }
    }
    let old_bd = match root.get("BlockData") {
        Some(Tag::ByteArray(b)) => b,
        _ => panic!(),
    };
    let wl = sx * sz;
    let mut new_bd = Vec::with_capacity(old_bd.len());
    let mut i = 0usize;
    let mut cell = 0usize;
    while i < old_bd.len() {
        let mut val = 0usize;
        let mut shift = 0u32;
        loop {
            let b = old_bd[i];
            i += 1;
            val |= ((b & 0x7F) as usize) << shift;
            if (b & 0x80) == 0 {
                break;
            }
            shift += 7;
        }
        let y = (cell / wl) as i32;
        let rem = cell % wl;
        let z = (rem / sx) as i32;
        let x = (rem % sx) as i32;
        let out_val = overrides.get(&(x, y, z)).copied().unwrap_or(val);
        encode_varint(&mut new_bd, out_val);
        cell += 1;
    }
    assert_eq!(cell, sx * sy * sz);
    root.insert("PaletteMax".to_string(), Tag::Int(next_id));
    root.insert("Palette".to_string(), Tag::Compound(pal_map));
    root.insert("BlockData".to_string(), Tag::ByteArray(new_bd));
    if let Some(Tag::List(bes)) = root.get_mut("BlockEntities") {
        for be in bes.iter_mut() {
            if let Tag::Compound(m) = be {
                if m.get("Id").and_then(Tag::as_str) == Some("minecraft:comparator") {
                    if let Some(pa) = m.get("Pos").and_then(Tag::as_int_array) {
                        if let Some(&sig) = comp_overrides.get(&(pa[0], pa[1], pa[2])) {
                            m.insert("OutputSignal".to_string(), Tag::Int(sig));
                        }
                    }
                }
            }
        }
    }
    let mut raw = Vec::new();
    raw.push(10);
    write_nbt_string(&mut raw, rname);
    write_nbt_tag(&mut raw, &root_tag);
    let out_file = std::fs::File::create(out_path).unwrap();
    let mut child = Command::new("gzip")
        .args(["-6", "-c"])
        .stdin(Stdio::piped())
        .stdout(Stdio::from(out_file))
        .spawn()
        .expect("spawn gzip");
    child.stdin.as_mut().unwrap().write_all(&raw).unwrap();
    drop(child.stdin.take());
    let status = child.wait().unwrap();
    assert!(status.success(), "gzip encode failed");
    let out_len = std::fs::metadata(out_path).map(|m| m.len()).unwrap_or(0);
    println!(
        "Exported patched schematic to {out_path} ({out_len} bytes) in {:.1} ms",
        t0.elapsed().as_secs_f64() * 1000.0
    );
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let path = args
        .get(1)
        .map(String::as_str)
        .unwrap_or("/Users/harrison/.gemini/antigravity-cli/brain/c9e702a7-d256-473b-b401-db4ffda63e8c/scratch/bycl_riscv.schem");
    let mode = args.get(2).map(String::as_str).unwrap_or("fib");
    let max_ticks: u64 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(9000);
    let out_schem = args.get(4).map(String::as_str);

    let (mut sim, root_tag, rname) = load_bycl(path);

    let _ = (STEP_BUTTON,); // documented hardware control coordinate

    if mode == "diag" {
        // Test 1: sll(7, 6, 2) for x2 in [0, 1, 2, 4, 5, 8, 13, 16, 21, 24]
        let mut p = vec![nop(), nop(), nop(), nop(), addi(6, 0, 1)];
        let vals = [1i32, 2, 4, 5, 8, 13, 16, 21, 24];
        for (idx, &v) in vals.iter().enumerate() {
            p.push(addi(2, 0, v));
            p.push(nop());
            p.push(nop());
            p.push(sll(7, 6, 2));
            p.push(nop());
            p.push(sw(7, 0, -4 - (idx as i32) * 4));
            p.push(nop());
        }
        p.push(jal(0, 0));
        p.push(jal(0, 0));
        for (i, &ins) in p.iter().enumerate() {
            write_mem_word(&mut sim, i, ins);
        }
        sim.use_block(CLEAR_SCREEN_LEVER);
        sim.use_block(RESET_LEVER);
        sim.use_block(CLK_LOCK_LEVER);
        for _ in 0..60 {
            sim.step();
        }
        sim.use_block(RESET_LEVER);
        sim.use_block(CLEAR_SCREEN_LEVER);
        for _ in 0..6500 {
            sim.step();
        }
        println!("\n=== DIAG: sll(1, v) across IO[0..9] ===");
        for (idx, &v) in vals.iter().enumerate() {
            let got = read_bar(&sim, 113 + (idx as i32) * 4, 195, &IO_LAMP_YS);
            let exp = 1u32 << (v as u32);
            let sh_used = got.trailing_zeros();
            println!("  v={v:2}: got={got:#010x} (1<<{sh_used:2}) | exp={exp:#010x} (1<<{v:2}) {}", if got == exp { "OK" } else { "DIFF" });
        }
        return;
    }

    if mode == "stock" {
        println!("\n=== STOCK PROGRAM DISASSEMBLY (non-zero words) ===");
        for w in 0..256 {
            let ins = read_mem_word(&sim, w);
            if ins != 0 {
                println!("  [{:#05x}] w={w:3}: {ins:08x}  {}", w * 4, disasm(ins, (w * 4) as u32));
            }
        }
        println!("\n=== STOCK INITIAL 64x64 SCREEN ===");
        print_screen(&read_screen(&sim), true);
        sim.use_block(CLK_LOCK_LEVER);
        let mut phase_ns = [0u64; 10];
        let t0 = Instant::now();
        let mut writes = 0usize;
        for _ in 0..max_ticks {
            let g0 = sim.world().state_gen();
            assert_eq!(sim.step_profiled(&mut phase_ns), StopReason::Completed);
            writes += (sim.world().state_gen() - g0) as usize;
        }
        let el = t0.elapsed().as_secs_f64();
        let tps = max_ticks as f64 / el;
        println!(
            "\nStock run: {max_ticks} ticks in {el:.3}s ({tps:.1} TPS, {:.1}x vanilla), writes={writes}, PC={:#x}, WB={:#x}",
            tps / 20.0,
            read_bar(&sim, 35, 92, &DEBUG_PC_YS),
            read_bar(&sim, 149, 10, &DEBUG_WB_YS)
        );
        return;
    }

    // --- Custom RV32I Fibonacci Bar-Chart program ---
    let prog = build_fib_barchart_program();
    println!("\n=== CUSTOM RV32I PROGRAM (Fibonacci Bar Chart) ===");
    for (i, &ins) in prog.iter().enumerate().take(36) {
        println!("  [{:#05x}] w={i:2}: {ins:08x}  {}", i * 4, disasm(ins, (i * 4) as u32));
    }
    let expected = run_ref_rv32(&prog, 1000);
    let expected_fb = ref_screen_fb(&expected);
    println!(
        "\nReference RV32I emulator: {} dynamic instrs, IO[0] (F8)={}, IO[1] (sum)={}, cols[2,5,8,11,14,17,20,23]={:?}",
        expected.instrs,
        expected.io[0],
        expected.io[1],
        [2, 5, 8, 11, 14, 17, 20, 23].map(|c| expected.screen_cols[c])
    );

    // Patch into Bycl's memory (and optionally export patched .schem before running)
    for (i, &ins) in prog.iter().enumerate() {
        write_mem_word(&mut sim, i, ins);
    }
    for (i, &ins) in prog.iter().enumerate() {
        assert_eq!(read_mem_word(&sim, i), ins, "memory writeback mismatch at word {i}");
    }
    if let Some(op) = out_schem {
        export_patched_schem(op, &rname, root_tag, &sim);
    }

    // Clear the screen with CLEAR_SCREEN_LEVER, reset PC->0 with RESET_LEVER, and start clock!
    sim.use_block(CLEAR_SCREEN_LEVER);
    sim.use_block(RESET_LEVER);
    sim.use_block(CLK_LOCK_LEVER);
    let mut phase_ns = [0u64; 10];
    let mut total_writes = 0usize;
    let t_run = Instant::now();
    for _ in 0..60 {
        let g0 = sim.world().state_gen();
        assert_eq!(sim.step_profiled(&mut phase_ns), StopReason::Completed);
        total_writes += (sim.world().state_gen() - g0) as usize;
    }
    sim.use_block(RESET_LEVER);
    sim.use_block(CLEAR_SCREEN_LEVER);

    let mut prev_io0 = read_bar(&sim, 113, 195, &IO_LAMP_YS);
    let mut prev_io1 = read_bar(&sim, 117, 195, &IO_LAMP_YS);
    let mut prev_io14 = read_bar(&sim, 169, 195, &IO_LAMP_YS);
    let mut prev_io15 = read_bar(&sim, 173, 195, &IO_LAMP_YS);
    let mut halted_at = None;
    let mut ticks_run = 60u64;
    let mut last_fb = read_screen(&sim);
    for t in 0..max_ticks {
        let g0 = sim.world().state_gen();
        assert_eq!(sim.step_profiled(&mut phase_ns), StopReason::Completed);
        total_writes += (sim.world().state_gen() - g0) as usize;
        ticks_run += 1;
        let io0 = read_bar(&sim, 113, 195, &IO_LAMP_YS);
        let io1 = read_bar(&sim, 117, 195, &IO_LAMP_YS);
        let io14 = read_bar(&sim, 169, 195, &IO_LAMP_YS);
        let io15 = read_bar(&sim, 173, 195, &IO_LAMP_YS);
        if io0 != prev_io0 || io1 != prev_io1 {
            println!("  t={t:5}: IO[0]={io0} ({io0:#x})  IO[1]={io1} ({io1:#x})  PC={:#x}", read_bar(&sim, 35, 92, &DEBUG_PC_YS));
            prev_io0 = io0;
            prev_io1 = io1;
        }
        if io14 != prev_io14 || io15 != prev_io15 {
            println!("  t={t:5}: IO[15](data)={io15:#x}  IO[14](col)={io14:#x}  PC={:#x}", read_bar(&sim, 35, 92, &DEBUG_PC_YS));
            prev_io14 = io14;
            prev_io15 = io15;
        }
        if (t + 1) % 500 == 0 {
            let fb = read_screen(&sim);
            let lit = fb.iter().flatten().filter(|&&b| b).count();
            if fb != last_fb {
                println!("  t={:4}: screen lit={lit}/4096 | PC={:#x}", t + 1, read_bar(&sim, 35, 92, &DEBUG_PC_YS));
                last_fb = fb;
            }
            if io0 == expected.io[0] && io1 == expected.io[1] && fb == expected_fb {
                halted_at = Some(t + 1);
                break;
            }
        }
    }
    let elapsed = t_run.elapsed().as_secs_f64();
    let tps = ticks_run as f64 / elapsed;
    let final_fb = read_screen(&sim);
    let final_io0 = read_bar(&sim, 113, 195, &IO_LAMP_YS);
    let final_io1 = read_bar(&sim, 117, 195, &IO_LAMP_YS);

    println!("\n=== BYCL 64x64 LAMP SCREEN OUTPUT ===");
    print_screen(&final_fb, true);

    let mut mismatches = 0usize;
    for r in 0..64 {
        for c in 0..64 {
            if final_fb[r][c] != expected_fb[r][c] {
                mismatches += 1;
            }
        }
    }
    println!("\n=== RV32I PARITY CHECK ===");
    println!(
        "  IO[0] (F8)  : mc-tick={final_io0} vs ref={} ({})",
        expected.io[0],
        if final_io0 == expected.io[0] { "MATCH" } else { "DIFF" }
    );
    println!(
        "  IO[1] (sum) : mc-tick={final_io1} vs ref={} ({})",
        expected.io[1],
        if final_io1 == expected.io[1] { "MATCH" } else { "DIFF" }
    );
    println!("  Screen pixels: {}/4096 exact match (mismatches={mismatches})", 4096 - mismatches);
    println!(
        "\n=== BYCL PERFORMANCE SUMMARY ===\n\
         Ticks: {ticks_run} (halted_parity_at={halted_at:?}) | Elapsed: {elapsed:.3}s\n\
         Throughput: {tps:.1} TPS ({:.1}x vanilla 20 TPS) | Writes: {total_writes}\n\
         Dynamic instrs: {} | Effective RV32I speed: {:.2} instr/s (mc-tick) vs ~{:.3} instr/s (20 TPS vanilla)",
        tps / 20.0,
        expected.instrs,
        expected.instrs as f64 / elapsed,
        20.0 / 60.0
    );
    let total_ns: f64 = phase_ns.iter().map(|&n| n as f64).sum();
    for (idx, ph) in mc_tick::PHASE_ORDER.iter().enumerate() {
        if phase_ns[idx] > 1_000 {
            println!(
                "  {:20?}: {:8.2} ms ({:5.1}%)",
                ph,
                phase_ns[idx] as f64 / 1e6,
                phase_ns[idx] as f64 * 100.0 / total_ns.max(1.0)
            );
        }
    }
}
