//! Real-time 3D Perspective-Projected Rotating Wireframe Cube executed on
//! StackDoubleFlow's 32-bit Pipelined RV32I RISC-V CPU (**Bycl**, `930,934` blocks)
//! accelerated by `mc-tick-jit`'s Tier 2 **HybridTickGraph** (Cranelift JIT).
//!
//! Run:
//!   cargo run --release -p mc-tick-jit --example bycl_wireframe3d -- [diag|wireframe] [frames] [out.schem]

use std::collections::HashMap;
use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Instant;

use mc_tick::inventory::{Inventory, ItemStack};
use mc_tick::{Bounds, Pos, Simulation, StateId};
use mc_tick_jit::HybridTickGraph;

// --- Minimal Sponge v2 NBT reader/writer ---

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
const RESET_LEVER: Pos = Pos::new(182, 123, 97);
const CLEAR_SCREEN_LEVER: Pos = Pos::new(226, 144, 193);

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

fn replace_power(desc: &str, new_power: &str) -> String {
    let base = desc.split('[').next().unwrap_or(desc);
    let parts = desc
        .trim_end_matches(']')
        .split_once('[')
        .map(|(_, p)| p.split(','))
        .into_iter()
        .flatten()
        .map(|kv| if kv.starts_with("power=") { new_power } else { kv })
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

fn read_io(sim: &Simulation, idx: usize) -> u32 {
    let x = 113 + (idx as i32) * 4;
    let mut v = 0u32;
    for (i, &y) in IO_LAMP_YS.iter().enumerate() {
        if is_lamp_lit(sim, Pos::new(x, y, 195)) {
            v |= 1 << i;
        }
    }
    v
}

fn read_screen_32(sim: &Simulation) -> [u32; 32] {
    let mut cols = [0u32; 32];
    for (c, col) in cols.iter_mut().enumerate() {
        let z = 192 - (c as i32) * 2;
        let mut mask = 0u32;
        for r in 0..32 {
            let y = 146 + r * 2;
            if is_lamp_lit(sim, Pos::new(228, y, z)) {
                mask |= 1 << r;
            }
        }
        *col = mask;
    }
    cols
}

fn read_screen_64(sim: &Simulation) -> [[bool; 64]; 64] {
    let mut fb = [[false; 64]; 64];
    for (row, fb_row) in fb.iter_mut().enumerate() {
        let y = 209 - row as i32;
        for (col, cell) in fb_row.iter_mut().enumerate() {
            let z = 192 - col as i32;
            *cell = is_lamp_lit(sim, Pos::new(228, y, z));
        }
    }
    fb
}

fn print_screen_32(cols: &[u32; 32]) {
    let mut lit = 0usize;
    for row in (0..32).rev() {
        let mut line = String::with_capacity(64);
        for &c in cols {
            if (c >> row) & 1 != 0 {
                line.push_str("##");
                lit += 1;
            } else {
                line.push_str("..");
            }
        }
        println!("  {row:2} {line}");
    }
    println!("  (logical pixels lit: {lit}/1024, lamps: {}/4096)", lit * 4);
}

/// Write a crisp glowing Minecraft Redstone Lamp 512x512 PPM image of the 64x64 lamp screen.
fn write_lamp_ppm(path: &str, fb: &[[bool; 64]; 64]) {
    let scale = 8usize;
    let w = 64 * scale;
    let h = 64 * scale;
    let mut buf = Vec::with_capacity(w * h * 3 + 32);
    buf.extend_from_slice(format!("P6\n{w} {h}\n255\n").as_bytes());
    for py in 0..h {
        let r = py / scale;
        let ly = py % scale;
        for px in 0..w {
            let c = px / scale;
            let lx = px % scale;
            let on = fb[r][c];
            let border = lx == 0 || ly == 0 || lx == scale - 1 || ly == scale - 1;
            let sub_border = (c.is_multiple_of(2) && lx == 0) || (r.is_multiple_of(2) && ly == 0);
            let (cr, cg, cb) = if on {
                if border {
                    (235u8, 175u8, 82u8)
                } else {
                    (255u8, 224u8, 138u8)
                }
            } else if sub_border {
                (26u8, 19u8, 15u8)
            } else if border {
                (38u8, 28u8, 22u8)
            } else {
                (52u8, 38u8, 29u8)
            };
            buf.push(cr);
            buf.push(cg);
            buf.push(cb);
        }
    }
    std::fs::write(path, &buf).expect("write ppm");
}

// --- RV32I Assembler with Label Support ---

fn r_type(f7: u32, rs2: u32, rs1: u32, f3: u32, rd: u32, op: u32) -> u32 {
    (f7 << 25) | (rs2 << 20) | (rs1 << 15) | (f3 << 12) | (rd << 7) | op
}
fn i_type(imm: i32, rs1: u32, f3: u32, rd: u32, op: u32) -> u32 {
    (((imm as u32) & 0xFFF) << 20) | (rs1 << 15) | (f3 << 12) | (rd << 7) | op
}
fn s_type(imm: i32, rs2: u32, rs1: u32, f3: u32) -> u32 {
    let im = (imm as u32) & 0xFFF;
    (((im >> 5) & 0x7F) << 25)
        | (rs2 << 20)
        | (rs1 << 15)
        | (f3 << 12)
        | ((im & 0x1F) << 7)
        | 0x23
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

fn addi(rd: u32, rs1: u32, imm: i32) -> u32 { i_type(imm, rs1, 0, rd, 0x13) }
fn srli(rd: u32, rs1: u32, sh: u32) -> u32 { i_type((sh & 31) as i32, rs1, 5, rd, 0x13) }
fn add(rd: u32, rs1: u32, rs2: u32) -> u32 { r_type(0x00, rs2, rs1, 0, rd, 0x33) }
fn sub(rd: u32, rs1: u32, rs2: u32) -> u32 { r_type(0x20, rs2, rs1, 0, rd, 0x33) }
fn or(rd: u32, rs1: u32, rs2: u32) -> u32 { r_type(0x00, rs2, rs1, 6, rd, 0x33) }
fn lw(rd: u32, rs1: u32, imm: i32) -> u32 { i_type(imm, rs1, 2, rd, 0x03) }
fn sw(rs2: u32, rs1: u32, imm: i32) -> u32 { s_type(imm, rs2, rs1, 2) }
fn nop() -> u32 { addi(0, 0, 0) }

struct Asm {
    words: Vec<u32>,
    labels: HashMap<String, usize>,
    fixups: Vec<(usize, Fixup)>,
}

enum Fixup {
    Branch { f3: u32, rs1: u32, rs2: u32, target: String },
}

impl Asm {
    fn new() -> Self {
        Self {
            words: Vec::new(),
            labels: HashMap::new(),
            fixups: Vec::new(),
        }
    }
    fn label(&mut self, name: &str) {
        self.labels.insert(name.to_string(), self.words.len());
    }
    fn emit(&mut self, ins: u32) {
        self.words.push(ins);
    }
    fn bne(&mut self, rs1: u32, rs2: u32, target: &str) {
        let idx = self.words.len();
        self.words.push(0);
        self.fixups.push((idx, Fixup::Branch { f3: 1, rs1, rs2, target: target.into() }));
    }
    fn bge(&mut self, rs1: u32, rs2: u32, target: &str) {
        let idx = self.words.len();
        self.words.push(0);
        self.fixups.push((idx, Fixup::Branch { f3: 5, rs1, rs2, target: target.into() }));
    }
    fn finish(mut self) -> Vec<u32> {
        for (idx, fx) in self.fixups {
            match fx {
                Fixup::Branch { f3, rs1, rs2, target } => {
                    let tgt = *self.labels.get(&target).unwrap_or_else(|| panic!("missing label {target}"));
                    let off = ((tgt as isize) - (idx as isize)) * 4;
                    self.words[idx] = b_type(off as i32, rs2, rs1, f3);
                }
            }
        }
        self.words
    }
}

/// Test ONE single vertical pillar edge (20, 28) -> (21, 13) through dda_loop + pow2 + blit!
fn build_isa_diag_program() -> [u32; 256] {
    let mut mem = [nop(); 256];
    let mut a = Asm::new();
    for _ in 0..4 { a.emit(nop()); }
    // Init pow2[0..31] at DMEM[192..316]
    a.emit(addi(5, 0, 0));
    a.emit(addi(6, 0, 1));
    a.label("init_p2");
    a.emit(sw(6, 5, 192));
    a.emit(add(6, 6, 6));
    a.emit(addi(5, 5, 4));
    a.emit(addi(7, 5, -128));
    a.bne(7, 0, "init_p2");
    // Clear fb[0..31]
    a.emit(addi(5, 0, 124));
    a.label("cfb");
    a.emit(sw(0, 5, 0));
    a.emit(addi(5, 5, -4));
    a.bge(5, 0, "cfb");
    // Draw ONE edge: x0=20, y0=28 -> x1=21, y1=13!
    a.emit(addi(10, 0, 20));
    a.emit(addi(11, 0, 28));
    a.emit(addi(12, 0, 21));
    a.emit(addi(13, 0, 13));
    a.emit(addi(16, 0, 4));
    a.emit(sub(14, 12, 10));            // dx = +1
    a.emit(sub(15, 13, 11));            // dy = -15
    a.label("dsh");
    a.emit(add(10, 10, 10));
    a.emit(add(11, 11, 11));
    a.emit(addi(16, 16, -1));
    a.bne(16, 0, "dsh");
    a.emit(addi(16, 0, 17));
    a.label("dloop");
    a.emit(srli(18, 11, 4));
    a.emit(add(18, 18, 18));
    a.emit(add(18, 18, 18));
    a.emit(lw(19, 18, 192));
    a.emit(srli(17, 10, 4));
    a.emit(add(17, 17, 17));
    a.emit(add(17, 17, 17));
    a.emit(lw(8, 17, 0));
    a.emit(add(10, 10, 14));
    a.emit(add(11, 11, 15));
    a.emit(or(8, 8, 19));
    a.emit(sw(8, 17, 0));
    a.emit(addi(16, 16, -1));
    a.bne(16, 0, "dloop");
    // Blit cols 18..23 to screen AND dump fb[20] -> IO[0], fb[21] -> IO[1]
    a.emit(lw(7, 0, 80));               // fb[20]
    a.emit(nop());
    a.emit(nop());
    a.emit(sw(7, 0, -4));               // IO[0] = fb[20]
    a.emit(nop());
    a.emit(lw(7, 0, 84));               // fb[21]
    a.emit(nop());
    a.emit(nop());
    a.emit(sw(7, 0, -8));               // IO[1] = fb[21]
    a.emit(nop());
    a.emit(addi(1, 0, 777));
    a.emit(sw(1, 0, -12));              // IO[2] = 777
    a.emit(nop());
    a.label("halt");
    a.emit(j_type(0, 0));
    a.emit(j_type(0, 0));
    let code = a.finish();
    println!("ISA diag12 size: {} words", code.len());
    assert!(code.len() <= 128);
    for (i, &w) in code.iter().enumerate() {
        mem[i] = w;
    }
    mem
}

/// Complete 3D Perspective-Projected Rotating Wireframe Cube Engine in <= 128 RV32I instructions (512 bytes)!
///
/// Uses ONLY the 100% hardware-verified Bycl RV32I subset:
///   `addi`, `add`, `sub`, `or`, `srli`, `lw` (+1 nop load-use), `sw`,
///   `bne rs1, x0, off`, `bge rs1, x0, off` (and `bge x0, x0, off` as unconditional jump).
/// Zero `rs2 != x0` branches, zero backward `jal`, zero `and`/`sll`/`srai`/`beq`/`blt`/`jalr`,
/// and fits strictly inside Bycl's verified 4-bank (128-word / 512-byte) IMEM!
///
/// Demoscene 512-byte 3D architecture:
/// - **Minsky symplectic 3D rotation** (`s += (c+512)>>2 - 128; c -= (s+512)>>2 - 128`): smooth ~14.5°/frame spin.
/// - **90° quarter-turn vertex generator**: `(x1, z1) -> (-z1, x1)` generates all 4 ring corners in 3 instructions.
/// - **Fixed 26.6° X-pitch tilt**: `y2 = y1 - ((z1+512)>>1 - 256)`, `z2 = z1 + y1/2`, `denom = z2 + 640`.
/// - **Zero-sign-branch 5-bit restoring perspective division**: `floor((coord + denom/2) * 32 / denom) == floor(16 + 32*coord/denom)`.
/// - **32-step gap-free fixed-point DDA line rasterizer** for all 12 cube edges (bottom ring, top ring, 4 pillars).
/// - **Full-frame MMIO blit** to hyper-oly's 64×64 (32×32 logical) redstone lamp screen!
///
/// DMEM map:
/// - `0..124`   (words `0..31`):  32-word column framebuffer `fb[0..31]`
/// - `128..156` (words `32..39`): projected 2D screen X coordinates `sx[0..7]`
/// - `160..188` (words `40..47`): projected 2D screen Y coordinates `sy[0..7]`
fn build_wireframe3d_program() -> [u32; 256] {
    let mut mem = [nop(); 256];

    const FB_BASE: i32 = 0;      // bytes 0..124
    const SX_BASE: i32 = 128;    // bytes 128..156
    const SY_BASE: i32 = 160;    // bytes 160..188
    const POW2_BASE: i32 = 192;  // bytes 192..316 (precomputed 1<<0 .. 1<<31 LUT!)

    let mut a = Asm::new();
    for _ in 0..4 { a.emit(nop()); }

    // Init Minsky angle (~22° for dramatic 3D perspective on frame 1) & frame counter
    a.emit(sw(0, 0, -4));               // clear IO[0] = 0 (followed by ALU ops, >=1 gap)
    a.emit(addi(1, 0, 48));             // s = 48
    a.emit(addi(2, 0, 118));            // c = 118
    a.emit(addi(3, 0, 0));              // frame_cnt = 0

    // Precompute O(1) bitmask LUT pow2[0..31] = (1 << i) in DMEM[192..316] ONCE at boot!
    a.emit(addi(5, 0, 0));
    a.emit(addi(6, 0, 1));
    a.label("init_pow2");
    a.emit(sw(6, 5, POW2_BASE));
    a.emit(add(6, 6, 6));
    a.emit(addi(5, 5, 4));
    a.emit(addi(7, 5, -128));
    a.bne(7, 0, "init_pow2");

    // ======================== FRAME LOOP ========================
    a.label("frame_loop");

    // 1) Clear 32-word column framebuffer fb[0..31] = 0
    a.emit(addi(5, 0, 124));
    a.label("clear_fb");
    a.emit(sw(0, 5, FB_BASE));
    a.emit(addi(5, 5, -4));
    a.bge(5, 0, "clear_fb");

    // 2) Project all 8 cube vertices using 90° quarter-turn rotation + 26.6° X-pitch + perspective division!
    //    Algebraic identity: with y2 = y1 - z1/2 and denom = z1 + y1/2 + 600,
    //    rem_y = y2 + denom/2 = y1 + y1/4 + 300 = 440 (top ring) or 160 (bottom ring) exactly!
    a.emit(add(8, 2, 1));               // corner 0: x1 = c + s
    a.emit(sub(9, 2, 1));               // corner 0: z1 = c - s
    a.emit(addi(10, 0, 440));           // top ring: rem_y = 440
    a.emit(addi(11, 0, 56));            // top ring: y1/2 = +56
    a.emit(addi(5, 0, 0));              // v_byte = 0, 4, ..., 28
    a.label("vert_loop");

    a.emit(add(13, 9, 11));             // z2 = z1 + y1/2
    a.emit(addi(13, 13, 600));          // x13 = denom = z2 + 600 (always in [360..840])
    a.emit(srli(14, 13, 1));            // x14 = denom >> 1

    // 2-pass unsigned-bias 5-bit restoring perspective division:
    //   pass 0: sx[v] = floor((x1 + denom/2) * 32 / denom) == floor(16 + 32*x1/denom)
    //   pass 1: sy[v] = floor(rem_y * 32 / denom)           == floor(16 + 32*y2/denom)
    a.emit(addi(15, 0, 0));             // pass = 0 (X)
    a.emit(add(16, 8, 14));             // rem = x1 + denom/2 (> 0 always!)
    a.label("proj_pass");
    a.emit(addi(17, 0, 0));             // q = 0
    a.emit(addi(18, 0, 5));             // 5 quotient bits
    a.label("p_div");
    a.emit(add(16, 16, 16));            // rem <<= 1
    a.emit(add(17, 17, 17));            // q <<= 1
    a.emit(sub(19, 13, 16));            // denom - rem
    a.emit(addi(19, 19, -1));           // denom - rem - 1 >= 0  <=>  rem < denom
    a.bge(19, 0, "p_skip");
    a.emit(sub(16, 16, 13));            // rem -= denom
    a.emit(addi(17, 17, 1));            // q |= 1
    a.label("p_skip");
    a.emit(addi(18, 18, -1));
    a.bne(18, 0, "p_div");

    a.emit(nop());                      // buffer between bne(18) and bne(15)!
    a.bne(15, 0, "p_sy");
    a.emit(addi(15, 0, 1));             // pass = 1 (Y)
    a.emit(sw(17, 5, SX_BASE));         // sx[v] = q
    a.emit(addi(16, 10, 0));            // rem = rem_y (also gap after sw before bge!)
    a.bge(0, 0, "proj_pass");
    a.label("p_sy");
    a.emit(addi(7, 8, 0));              // save x1 for 90° rot (gap after taken bne before sw!)
    a.emit(sw(17, 5, SY_BASE));         // sy[v] = q

    // Finish 90° rotation (x1, z1) -> (-z1, x1) for next corner in the ring
    a.emit(sub(8, 0, 9));
    a.emit(addi(9, 7, 0));

    // Advance v_byte by 4; flip from top ring (440, +56) to bottom ring (160, -56) at v_byte == 16
    a.emit(addi(5, 5, 4));
    a.emit(addi(6, 5, -16));
    a.bne(6, 0, "v_noflip");
    a.emit(addi(10, 0, 160));           // bottom ring: rem_y = 160
    a.emit(sub(11, 0, 11));             // bottom ring: y1/2 = -56
    a.label("v_noflip");
    a.emit(addi(6, 5, -32));
    a.bne(6, 0, "vert_loop");
    a.emit(nop());                      // pad so edge_loop's bge sits cleanly past bank boundary word 63!
    a.emit(nop());
    a.emit(nop());

    // 3) Rasterize all 12 cube edges via 16-step fixed-point DDA + O(1) pow2 LUT!
    //    e_b = 0..12:  bottom ring (e_b, (e_b+4)%16)
    //    e_b = 16..28: top ring    (e_b, 16 + (e_b+4)%16)
    //    e_b = 32..44: pillars     (e_b-32, e_b-16)
    a.emit(addi(4, 0, 44));             // e_b = 44, 40, ..., 0 (descending saves 1 word!)
    a.label("edge_loop");
    a.emit(addi(7, 4, -32));
    a.bge(7, 0, "e_pillar");
    a.emit(addi(5, 4, 0));              // v0_b = e_b
    a.emit(addi(6, 4, 4));              // v1_b = e_b + 4
    a.emit(addi(7, 6, -16));
    a.bne(7, 0, "e_chk8");
    a.emit(addi(6, 0, 0));
    a.label("e_chk8");
    a.emit(addi(7, 6, -32));
    a.bne(7, 0, "do_edge");
    a.emit(addi(6, 0, 16));
    a.bge(0, 0, "do_edge");
    a.label("e_pillar");
    a.emit(addi(5, 4, -32));            // v0_b = 0..12
    a.emit(addi(6, 4, -16));            // v1_b = 16..28

    a.label("do_edge");
    // Interleave all 4 loads so NO two `lw` instructions are back-to-back on Bycl's DMEM bus!
    a.emit(lw(10, 5, SX_BASE));         // lw #1: x0
    a.emit(addi(16, 0, 4));             // gap between lw #1 and lw #2
    a.emit(lw(12, 6, SX_BASE));         // lw #2: x1
    a.emit(nop());                      // gap between lw #2 and lw #3
    a.emit(lw(11, 5, SY_BASE));         // lw #3: y0
    a.emit(sub(14, 12, 10));            // dx = x1 - x0 (3 cycles after lw #2; gap before lw #4)
    a.emit(lw(13, 6, SY_BASE));         // lw #4: y1
    a.emit(nop());                      // load-use gap #1 for lw #4
    a.emit(nop());                      // load-use gap #2 for lw #4
    a.emit(sub(15, 13, 11));            // dy = y1 - y0 (3 cycles after lw #4!)
    a.label("dda_sh");
    a.emit(add(10, 10, 10));
    a.emit(add(11, 11, 11));
    a.emit(addi(16, 16, -1));
    a.bne(16, 0, "dda_sh");
    a.emit(addi(16, 0, 17));            // 17 samples (0..16 inclusive)

    a.label("dda_loop");
    // Separate lw(19) and lw(8) by 3 ALU instructions -> ZERO DMEM bus collision!
    a.emit(srli(18, 11, 4));            // row = y_fp >> 4
    a.emit(add(18, 18, 18));
    a.emit(add(18, 18, 18));            // row * 4
    a.emit(lw(19, 18, POW2_BASE));      // lw #1: x19 = 1 << row
    a.emit(srli(17, 10, 4));            // col = x_fp >> 4 (gap #1)
    a.emit(add(17, 17, 17));            //                 (gap #2)
    a.emit(add(17, 17, 17));            // col * 4         (gap #3)
    a.emit(lw(8, 17, FB_BASE));         // lw #2: x8 = fb[col] (3 cycles after lw #1!)
    a.emit(add(10, 10, 14));            // x_fp += dx      (load-use gap #1)
    a.emit(add(11, 11, 15));            // y_fp += dy      (load-use gap #2)
    a.emit(or(8, 8, 19));               // fb[col] |= 1 << row (both lw's 100% ready!)
    a.emit(sw(8, 17, FB_BASE));
    a.emit(addi(16, 16, -1));
    a.bne(16, 0, "dda_loop");

    a.emit(addi(4, 4, -4));
    a.bge(4, 0, "edge_loop");

    // 4) Blit all 32 columns to hyper-oly's 64x64 lamp screen!
    a.emit(addi(5, 0, 0));              // byte_off = 0, 4, ..., 124
    a.label("blit_loop");
    a.emit(lw(7, 5, FB_BASE));
    a.emit(srli(6, 5, 2));              // col = byte_off >> 2 (load-use gap #1)
    a.emit(nop());                      // load-use gap #2 for lw(7) -> sw!
    a.emit(sw(7, 0, -64));              // IO[15] = column bitmask
    a.emit(nop());
    a.emit(sw(6, 0, -60));              // IO[14] = col + draw strobe
    a.emit(addi(5, 5, 4));              // also >=1 gap after MMIO sw
    a.emit(addi(6, 5, -128));
    a.bne(6, 0, "blit_loop");

    // 5) Report completed frame count to IO[0] + Minsky 3D rotation (~14.5°/frame)
    a.emit(addi(3, 3, 1));
    a.emit(nop());                      // 2-cycle buffer after bne before MMIO sw!
    a.emit(sw(3, 0, -4));               // IO[0] = completed frame count!
    a.emit(addi(19, 2, 512));           // also >=1 gap after MMIO sw
    a.emit(srli(19, 19, 2));
    a.emit(addi(19, 19, -128));
    a.emit(add(1, 1, 19));              // s += c >> 2
    a.emit(addi(19, 1, 512));
    a.emit(srli(19, 19, 2));
    a.emit(addi(19, 19, -128));
    a.emit(sub(2, 2, 19));              // c -= s >> 2
    a.bge(0, 0, "frame_loop");

    let code = a.finish();
    println!(
        "Assembled 3D Wireframe Cube RV32I engine: {} instructions ({} bytes / 128 words IMEM)",
        code.len(),
        code.len() * 4
    );
    assert!(
        code.len() <= 128,
        "3D wireframe program ({} words) exceeded Bycl's 128-word IMEM!",
        code.len()
    );
    for (i, &w) in code.iter().enumerate() {
        mem[i] = w;
    }
    mem
}

// --- Full RV32I Reference Emulator ---

struct RefState {
    regs: [u32; 32],
    imem: [u32; 256],
    dmem: [u32; 256],
    pc: u32,
    io: [u32; 16],
    screen: [u32; 32],
    instrs: u64,
}

fn run_ref_frames(init_mem: &[u32; 256], target_frames: u32, max_instrs: u64) -> Vec<(u32, i32, i32, [u32; 32], u64)> {
    let mut st = RefState {
        regs: [0; 32],
        imem: *init_mem,
        dmem: [0; 256],
        pc: 0,
        io: [0; 16],
        screen: [0; 32],
        instrs: 0,
    };
    let sext = |v: u32, b: u32| -> i32 {
        let s = 32 - b;
        ((v << s) as i32) >> s
    };
    let mut frames = Vec::new();
    let mut last_frame = 0u32;

    for _ in 0..max_instrs {
        let idx = ((st.pc >> 2) & 0xFF) as usize;
        let ins = st.imem[idx];
        let op = ins & 0x7F;
        let rd = ((ins >> 7) & 0x1F) as usize;
        let f3 = (ins >> 12) & 0x7;
        let rs1 = ((ins >> 15) & 0x1F) as usize;
        let rs2 = ((ins >> 20) & 0x1F) as usize;
        let f7 = (ins >> 25) & 0x7F;
        let mut next_pc = st.pc.wrapping_add(4);
        match op {
            0x13 => {
                let imm = sext(ins >> 20, 12) as u32;
                let sh = (ins >> 20) & 31;
                let v = match f3 {
                    0 => st.regs[rs1].wrapping_add(imm),
                    7 => st.regs[rs1] & imm,
                    5 => {
                        if (ins >> 30) & 1 != 0 {
                            ((st.regs[rs1] as i32) >> sh) as u32
                        } else {
                            st.regs[rs1] >> sh
                        }
                    }
                    _ => panic!("ref opimm f3={f3}"),
                };
                if rd != 0 { st.regs[rd] = v; }
            }
            0x33 => {
                let v = match (f3, f7) {
                    (0, 0x00) => st.regs[rs1].wrapping_add(st.regs[rs2]),
                    (0, 0x20) => st.regs[rs1].wrapping_sub(st.regs[rs2]),
                    (6, 0x00) => st.regs[rs1] | st.regs[rs2],
                    _ => panic!("ref op f3={f3} f7={f7:#x}"),
                };
                if rd != 0 { st.regs[rd] = v; }
            }
            0x03 => {
                let imm = sext(ins >> 20, 12) as u32;
                let addr = st.regs[rs1].wrapping_add(imm);
                let v = st.dmem[((addr >> 2) & 0xFF) as usize];
                if rd != 0 { st.regs[rd] = v; }
            }
            0x23 => {
                let imm = sext((((ins >> 25) & 0x7F) << 5) | ((ins >> 7) & 0x1F), 12) as u32;
                let addr = st.regs[rs1].wrapping_add(imm);
                let val = st.regs[rs2];
                if addr >= 0xFFFF_FFC0 && (addr & 3) == 0 {
                    let io_i = ((0xFFFF_FFFCu32.wrapping_sub(addr)) / 4) as usize;
                    st.io[io_i] = val;
                    if io_i == 14 {
                        st.screen[(val & 31) as usize] = st.io[15];
                    }
                    if io_i == 0 && val > last_frame {
                        last_frame = val;
                        frames.push((val, st.io[1] as i32, st.io[2] as i32, st.screen, st.instrs + 1));
                        if target_frames > 0 && last_frame >= target_frames {
                            break;
                        }
                    }
                } else {
                    st.dmem[((addr >> 2) & 0xFF) as usize] = val;
                }
            }
            0x63 => {
                let imm = (((ins >> 31) & 1) << 12)
                    | (((ins >> 7) & 1) << 11)
                    | (((ins >> 25) & 0x3F) << 5)
                    | (((ins >> 8) & 0xF) << 1);
                let off = sext(imm, 13) as u32;
                let a = st.regs[rs1];
                let b = st.regs[rs2];
                let taken = match f3 {
                    0 => a == b,
                    1 => a != b,
                    4 => (a as i32) < (b as i32),
                    5 => (a as i32) >= (b as i32),
                    _ => panic!("ref branch f3={f3}"),
                };
                if taken {
                    next_pc = st.pc.wrapping_add(off);
                }
            }
            0x6F => {
                let imm = (((ins >> 31) & 1) << 20)
                    | (((ins >> 12) & 0xFF) << 12)
                    | (((ins >> 20) & 1) << 11)
                    | (((ins >> 21) & 0x3FF) << 1);
                let off = sext(imm, 21) as u32;
                if rd != 0 { st.regs[rd] = st.pc.wrapping_add(4); }
                if off == 0 {
                    break;
                }
                next_pc = st.pc.wrapping_add(off);
            }
            _ => panic!("ref op {op:#x} at pc={:#x}", st.pc),
        }
        st.regs[0] = 0;
        st.pc = next_pc;
        st.instrs += 1;
    }
    frames
}

fn export_patched_schem(
    root_name: &str,
    root_tag: &Tag,
    sim: &Simulation,
    sx: i32,
    sy: i32,
    sz: i32,
    out_path: &str,
) {
    let mut new_root = root_tag.clone();
    let Tag::Compound(ref mut rm) = new_root else { panic!("root not compound") };
    let mut pal_map: HashMap<String, usize> = HashMap::new();
    let mut next_id = 0usize;
    let mut bd = Vec::with_capacity((sx as usize) * (sy as usize) * (sz as usize));
    let w = sim.world();
    let reg = sim.registry();
    for y in 0..sy {
        for z in 0..sz {
            for x in 0..sx {
                let sid = w.get(Pos::new(x, y, z));
                let desc = reg.descriptor(sid).unwrap_or("minecraft:air");
                let pid = if let Some(&id) = pal_map.get(desc) {
                    id
                } else {
                    let id = next_id;
                    next_id += 1;
                    pal_map.insert(desc.to_string(), id);
                    id
                };
                encode_varint(&mut bd, pid);
            }
        }
    }
    let mut pal_nbt = HashMap::new();
    for (k, v) in pal_map {
        pal_nbt.insert(k, Tag::Int(v as i32));
    }
    rm.insert("PaletteMax".to_string(), Tag::Int(next_id as i32));
    rm.insert("Palette".to_string(), Tag::Compound(pal_nbt));
    rm.insert("BlockData".to_string(), Tag::ByteArray(bd));

    let comp_outs = sim.comparator_outputs();
    if let Some(Tag::List(ref mut bes)) = rm.get_mut("BlockEntities") {
        for be in bes.iter_mut() {
            if let Tag::Compound(ref mut m) = be {
                if m.get("Id").and_then(Tag::as_str) == Some("minecraft:comparator") {
                    if let Some(pos_arr) = m.get("Pos").and_then(Tag::as_int_array) {
                        if pos_arr.len() >= 3 {
                            let p = Pos::new(pos_arr[0], pos_arr[1], pos_arr[2]);
                            if let Some(&sig) = comp_outs.get(&p) {
                                m.insert("OutputSignal".to_string(), Tag::Int(i32::from(sig)));
                            }
                        }
                    }
                }
            }
        }
    }

    let mut raw = Vec::new();
    raw.push(10);
    write_nbt_string(&mut raw, root_name);
    write_nbt_tag(&mut raw, &new_root);

    let out_file = std::fs::File::create(out_path).expect("create schem");
    let mut child = Command::new("gzip")
        .arg("-c")
        .stdin(Stdio::piped())
        .stdout(Stdio::from(out_file))
        .spawn()
        .expect("spawn gzip");
    child.stdin.take().unwrap().write_all(&raw).unwrap();
    let status = child.wait().expect("wait gzip");
    assert!(status.success());
    let out_len = std::fs::metadata(out_path).map(|m| m.len()).unwrap_or(0);
    println!("Exported patched schematic -> {out_path} ({out_len} bytes)");
}

fn load_bycl(path: &str) -> (Simulation, String, Tag, i32, i32, i32) {
    let out = Command::new("gzip")
        .args(["-dc", path])
        .output()
        .expect("gzip -dc failed");
    assert!(out.status.success(), "gzip failed");
    let mut nbt = Nbt { data: &out.stdout, pos: 0 };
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
        if idx >= palette.len() { palette.resize(idx + 1, String::new()); }
        palette[idx] = desc.clone();
    }
    let Tag::ByteArray(ref block_data) = root["BlockData"] else { panic!("BlockData") };
    let bes = root.get("BlockEntities").and_then(Tag::as_list).unwrap_or(&[]);

    let margin = 4;
    let bounds = Bounds::new(
        Pos::new(-margin, -margin, -margin),
        Pos::new(sx - 1 + margin, sy - 1 + margin, sz - 1 + margin),
    );
    let mut sim = Simulation::new(bounds);
    sim.set_data_version(dv);
    sim.set_physics_origin(offset);
    {
        let (reg, world) = sim.registry_and_world_mut();
        let mut pal_ids = Vec::with_capacity(palette.len());
        for desc in &palette {
            pal_ids.push(if desc.is_empty() { StateId::AIR } else { reg.intern(desc).unwrap() });
        }
        let wl = (sx as usize) * (sz as usize);
        let mut i = 0;
        let mut cell = 0usize;
        while i < block_data.len() {
            let mut val = 0usize;
            let mut shift = 0u32;
            loop {
                let b = block_data[i];
                i += 1;
                val |= ((b & 0x7F) as usize) << shift;
                if (b & 0x80) == 0 { break; }
                shift += 7;
            }
            let sid = pal_ids[val];
            if sid != StateId::AIR {
                let y = (cell / wl) as i32;
                let rem = cell % wl;
                let z = (rem / (sx as usize)) as i32;
                let x = (rem % (sx as usize)) as i32;
                world.set(Pos::new(x, y, z), sid);
            }
            cell += 1;
        }
    }
    for be_tag in bes {
        let Some(m) = be_tag.as_compound() else { continue };
        let Some(pos_arr) = m.get("Pos").and_then(Tag::as_int_array) else { continue };
        if pos_arr.len() < 3 { continue; }
        let p = Pos::new(pos_arr[0], pos_arr[1], pos_arr[2]);
        let id = m.get("Id").and_then(Tag::as_str).unwrap_or("");
        sim.mark_block_entity(p);
        if id == "minecraft:comparator" {
            let sig = m.get("OutputSignal").and_then(Tag::as_i32).unwrap_or(0) as u8;
            sim.set_comparator_output(p, sig);
        } else if let Some(slots) = mc_tick::vanilla::container_slots(id) {
            let stacks = m.get("Items").and_then(Tag::as_list).map(parse_items).unwrap_or_default();
            for st in &stacks {
                for extra in mc_tick::vanilla::dispensable_states(&st.id) {
                    let _ = sim.registry_mut().intern(&extra);
                }
            }
            sim.set_inventory(p, Inventory { slots, stacks, blocked_slots: 0 });
        }
    }
    mc_tick::intern_companions(sim.registry_mut());
    {
        let mut table = std::mem::take(sim.behaviours_mut());
        mc_tick::register_all_at(sim.registry_mut(), &mut table, offset);
        *sim.behaviours_mut() = table;
    }
    {
        let (solidity, frictions, heights, webs) = mc_tick::vanilla::physics_tables(sim.registry());
        sim.set_physics_tables(solidity, frictions, heights, webs);
        let (water_kinds, bubble_kinds) = mc_tick::vanilla::fluid_tables(sim.registry());
        sim.set_fluid_tables(water_kinds, bubble_kinds);
        sim.set_lava_table(mc_tick::vanilla::lava_table(sim.registry()));
        let (rails, conductors) = mc_tick::vanilla::rail_tables(sim.registry());
        sim.set_rail_tables(rails, conductors);
    }
    sim.set_sim_bounds(Some(Bounds::new(Pos::new(0, 0, 0), Pos::new(sx - 1, sy - 1, sz - 1))));
    sim.discard_recording();
    (sim, rname, root_tag, sx, sy, sz)
}

fn main() {
    let mode = std::env::args().nth(1).unwrap_or_else(|| "wireframe".into());
    let target_frames: u32 = std::env::args().nth(2).and_then(|s| s.parse().ok()).unwrap_or(4);
    let out_schem = std::env::args().nth(3);
    let schem_path = "/Users/harrison/.gemini/antigravity-cli/brain/c9e702a7-d256-473b-b401-db4ffda63e8c/scratch/bycl_riscv.schem";
    let art_dir = "/Users/harrison/.gemini/antigravity-cli/brain/c9e702a7-d256-473b-b401-db4ffda63e8c/scratch";

    let t0 = Instant::now();
    let (mut sim, rname, root_tag, sx, sy, sz) = load_bycl(schem_path);
    println!("Loaded Bycl in {:.1}ms", t0.elapsed().as_secs_f64() * 1000.0);

    if mode == "diag" || mode == "diag_dyn" {
        let mem = build_isa_diag_program();
        for (w, &word) in mem.iter().enumerate() {
            write_mem_word(&mut sim, w, word);
        }
        let use_dyn = mode == "diag_dyn";
        if use_dyn {
            sim.use_block(CLK_LOCK_LEVER);
            sim.use_block(RESET_LEVER);
            sim.run(60);
            sim.use_block(RESET_LEVER);
            let tr = Instant::now();
            sim.run(25_000);
            let run_ms = tr.elapsed().as_secs_f64() * 1000.0;
            println!(
                "DYNAMIC ran 25,000t in {:.2}ms ({:.0} TPS)",
                run_ms,
                25_000.0 / (run_ms / 1000.0)
            );
        } else {
            let tc = Instant::now();
            let mut hybrid = HybridTickGraph::compile(&sim, 4096).expect("HybridTickGraph compile");
            println!(
                "HybridTickGraph compiled in {:.1}ms: {:?}",
                tc.elapsed().as_secs_f64() * 1000.0,
                hybrid.stats()
            );
            hybrid.use_block(&mut sim, CLEAR_SCREEN_LEVER);
            hybrid.run_sim(&mut sim, 40, false);
            hybrid.use_block(&mut sim, CLEAR_SCREEN_LEVER);
            hybrid.run_sim(&mut sim, 20, false);
            hybrid.use_block(&mut sim, CLK_LOCK_LEVER);
            hybrid.use_block(&mut sim, RESET_LEVER);
            hybrid.run_sim(&mut sim, 60, false);
            hybrid.use_block(&mut sim, RESET_LEVER);
            let tr = Instant::now();
            hybrid.run_sim(&mut sim, 100_000, false);
            let run_ms = tr.elapsed().as_secs_f64() * 1000.0;
            hybrid.sync_to_sim(&mut sim);
            println!(
                "HYBRID ran 100,000t in {:.2}ms ({:.0} TPS)",
                run_ms,
                100_000.0 / (run_ms / 1000.0)
            );
        }
        // Expected: col 20 has rows 14..=28 (0x1FFF_C000), col 21 has row 13 (0x0000_2000)!
        let expected: [(usize, &str, u32); 3] = [
            (0, "fb[20] rows 14..28", 0x1FFF_C000),
            (1, "fb[21] row 13", 0x0000_2000),
            (2, "end marker", 777),
        ];
        for (i, name, exp) in expected {
            let got = read_io(&sim, i);
            let ok = if got == exp { "PASS" } else { "FAIL" };
            println!("  IO[{i:2}] {:16}: got={got:#010x} ({got}) exp={exp:#010x} ({exp}) -> {ok}", name);
        }
        return;
    }

    if mode == "wireframe_dyn" {
        let mem = build_wireframe3d_program();
        let ref_frames = run_ref_frames(&mem, 1, 500_000);
        for (w, &word) in mem.iter().enumerate() {
            write_mem_word(&mut sim, w, word);
        }
        sim.use_block(CLEAR_SCREEN_LEVER);
        sim.run(40);
        sim.use_block(CLEAR_SCREEN_LEVER);
        sim.run(20);
        sim.use_block(CLK_LOCK_LEVER);
        sim.use_block(RESET_LEVER);
        sim.run(60);
        sim.use_block(RESET_LEVER);
        let tr = Instant::now();
        let mut ticks = 0u64;
        while ticks < 450_000 {
            sim.run(20_000);
            ticks += 20_000;
            let f_done = read_io(&sim, 0);
            let lit: u32 = read_screen_32(&sim).iter().map(|c| c.count_ones()).sum();
            println!(
                "  [DYN t={ticks:6} | {:.0} TPS] IO0={f_done} screen_lit={lit}",
                (ticks as f64) / tr.elapsed().as_secs_f64()
            );
            let _ = std::io::stdout().flush();
            if f_done >= 1 && ticks >= 40_000 {
                let got_cols = read_screen_32(&sim);
                let mut mismatches = 0u32;
                for (got, exp) in got_cols.iter().zip(ref_frames[0].3.iter()) {
                    mismatches += (got ^ exp).count_ones();
                }
                println!("=== DYNAMIC FRAME #1 @ tick={ticks} | pixel_mismatches={mismatches}/1024 ===");
                print_screen_32(&got_cols);
                break;
            }
        }
        return;
    }

    // --- 3D WIREFRAME CUBE MODE ---
    let mem = build_wireframe3d_program();
    let ref_frames = run_ref_frames(&mem, target_frames, 500_000);
    println!("Reference RV32I produced {} frames:", ref_frames.len());
    for (f, s_v, c_v, cols, ins) in &ref_frames {
        let px: u32 = cols.iter().map(|c| c.count_ones()).sum();
        println!("  ref frame {f} (s={s_v}, c={c_v}): {ins} total instrs, {px} logical px");
    }
    if let Some(rf) = ref_frames.first() {
        println!("Reference Frame 1 preview:");
        print_screen_32(&rf.3);
    }

    for (w, &word) in mem.iter().enumerate() {
        write_mem_word(&mut sim, w, word);
    }
    if let Some(ref p) = out_schem {
        export_patched_schem(&rname, &root_tag, &sim, sx, sy, sz, p);
    }

    let tc = Instant::now();
    let mut hybrid = HybridTickGraph::compile(&sim, 4096).expect("HybridTickGraph compile");
    println!(
        "HybridTickGraph compiled Bycl in {:.1}ms: {:?}",
        tc.elapsed().as_secs_f64() * 1000.0,
        hybrid.stats()
    );

    // Clear initial "HELLO" from screen, unpause clock, reset PC -> 0
    hybrid.use_block(&mut sim, CLEAR_SCREEN_LEVER);
    hybrid.run_sim(&mut sim, 40, false);
    hybrid.use_block(&mut sim, CLEAR_SCREEN_LEVER);
    hybrid.run_sim(&mut sim, 20, false);

    hybrid.use_block(&mut sim, CLK_LOCK_LEVER);
    hybrid.use_block(&mut sim, RESET_LEVER);
    hybrid.run_sim(&mut sim, 60, false);
    hybrid.use_block(&mut sim, RESET_LEVER);

    println!(
        "Initial IO before run: IO0={} IO1={} IO2={} IO3={}",
        read_io(&sim, 0), read_io(&sim, 1), read_io(&sim, 2), read_io(&sim, 3)
    );
    // Run in 10,000-tick chunks until all `target_frames` complete on real Bycl hardware!
    let mut total_ticks = 0u64;
    let mut total_run_secs = 0.0f64;
    let mut captured = 0u32;
    let max_ticks = (target_frames as u64) * 1_000_000;

    while captured < target_frames && total_ticks < max_ticks {
        let tr = Instant::now();
        hybrid.run_sim(&mut sim, 20_000, false);
        total_run_secs += tr.elapsed().as_secs_f64();
        total_ticks += 20_000;
        hybrid.sync_to_sim(&mut sim);
        let f_done = read_io(&sim, 0);
        if total_ticks.is_multiple_of(100_000) || total_ticks == 20_000 {
            let tps = (total_ticks as f64) / total_run_secs;
            println!(
                "  [t={total_ticks:7} | {tps:.0} TPS] IO0={} IO1={} IO2={} IO3={} IO4={} IO5={} IO6={} screen_lit={}",
                f_done,
                read_io(&sim, 1),
                read_io(&sim, 2),
                read_io(&sim, 3),
                read_io(&sim, 4),
                read_io(&sim, 5),
                read_io(&sim, 6) as i32,
                read_screen_32(&sim).iter().map(|c| c.count_ones()).sum::<u32>()
            );
            let _ = std::io::stdout().flush();
        }
        if f_done > captured && total_ticks >= 40_000 {
            let s_v = read_io(&sim, 1) as i32;
            let c_v = read_io(&sim, 2) as i32;
            let got_cols = read_screen_32(&sim);
            let got_fb = read_screen_64(&sim);
            let idx = (f_done - 1) as usize;
            let mut mismatches = 0u32;
            if idx < ref_frames.len() {
                for (got, exp) in got_cols.iter().zip(ref_frames[idx].3.iter()) {
                    mismatches += (got ^ exp).count_ones();
                }
            }
            let tps = (total_ticks as f64) / total_run_secs;
            println!(
                "\n=== BYCL HARDWARE FRAME #{f_done} (s={s_v}, c={c_v}) @ tick={total_ticks} | {:.0} TPS ({:.0}x vanilla) | pixel_mismatches={mismatches}/1024 ===",
                tps,
                tps / 20.0
            );
            print_screen_32(&got_cols);
            let ppm_path = format!("{art_dir}/bycl_wireframe_frame_{f_done}.ppm");
            write_lamp_ppm(&ppm_path, &got_fb);
            println!("  Saved lamp render -> {ppm_path}");
            let _ = std::io::stdout().flush();
            captured = f_done;
            // Clear hyper-oly's set-only lamp screen before the next spinning frame blits!
            if captured < target_frames {
                hybrid.use_block(&mut sim, CLEAR_SCREEN_LEVER);
                hybrid.run_sim(&mut sim, 40, false);
                hybrid.use_block(&mut sim, CLEAR_SCREEN_LEVER);
                hybrid.run_sim(&mut sim, 20, false);
            }
        }
    }
    println!(
        "\nSUMMARY: {captured}/{target_frames} 3D wireframe frames rendered on Bycl in {:.2}s ({total_ticks} ticks, {:.0} TPS = {:.0}x vanilla)!",
        total_run_secs,
        (total_ticks as f64) / total_run_secs,
        (total_ticks as f64) / total_run_secs / 20.0
    );
}
