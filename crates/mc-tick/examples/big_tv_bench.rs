//! Load, inspect, trigger, and benchmark BIG TV b7 (CraftyMasterman / Sloimay /
//! TheaMC / SacredRedstone / MythicalPingu's 672×378-subpixel / 224×126 RGB
//! Copper Bulb Redstone TV, `~130M` non-air blocks across `688×384×688` cells)
//! directly from its Anvil `.mca` region files in `mc-tick`.
//!
//! Zero external dependencies: includes minimal pure-Rust RFC 1950/1951
//! zlib/DEFLATE inflate + Anvil NBT + palette/packed-longs decoder.
//!
//! Usage:
//!   cargo run --release -p mc-tick --features live-wire-plans --example big_tv_bench -- \
//!     [world_dir] [ticks] [button: on|next|reset|both]

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::time::Instant;

use mc_tick::inventory::{Inventory, ItemStack};
use mc_tick::{Bounds, Pos, Simulation, StateId, StopReason};

// --- Minimal zero-dependency RFC 1950 / 1951 zlib+DEFLATE inflater ---

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    buf: u64,
    bits: u32,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            buf: 0,
            bits: 0,
        }
    }
    #[inline]
    fn fill(&mut self) {
        while self.bits <= 56 && self.pos < self.data.len() {
            self.buf |= u64::from(self.data[self.pos]) << self.bits;
            self.pos += 1;
            self.bits += 8;
        }
    }
    #[inline]
    fn read(&mut self, n: u32) -> u32 {
        if self.bits < n {
            self.fill();
        }
        let v = (self.buf & ((1u64 << n) - 1)) as u32;
        self.buf >>= n;
        self.bits -= n;
        v
    }
    fn align_byte(&mut self) {
        let rem = self.bits & 7;
        if rem > 0 {
            self.buf >>= rem;
            self.bits -= rem;
        }
    }
    fn read_bytes(&mut self, out: &mut Vec<u8>, n: usize) {
        debug_assert_eq!(self.bits & 7, 0);
        let mut left = n;
        while self.bits >= 8 && left > 0 {
            out.push((self.buf & 0xFF) as u8);
            self.buf >>= 8;
            self.bits -= 8;
            left -= 1;
        }
        out.extend_from_slice(&self.data[self.pos..self.pos + left]);
        self.pos += left;
    }
}

struct HuffTable {
    max_bits: u32,
    // Fast lookup table for up to 15-bit codes: entry = (sym << 4) | len (0 = invalid).
    // For BIG TV's chunks we keep primary table at max_bits (<= 15, max 32k u32 = 128 KB).
    fast: Vec<u32>,
}

impl HuffTable {
    fn build(lengths: &[u8]) -> Self {
        let mut max_bits = 0u32;
        let mut counts = [0u32; 16];
        for &l in lengths {
            if l > 0 {
                let lu = l as usize;
                counts[lu] += 1;
                if (l as u32) > max_bits {
                    max_bits = l as u32;
                }
            }
        }
        if max_bits == 0 {
            return Self {
                max_bits: 1,
                fast: vec![0; 2],
            };
        }
        let mut next_code = [0u32; 16];
        let mut code = 0u32;
        for bits in 1..=15 {
            code = (code + counts[bits - 1]) << 1;
            next_code[bits] = code;
        }
        let table_len = 1usize << max_bits;
        let mut fast = vec![0u32; table_len];
        for (sym, &l) in lengths.iter().enumerate() {
            if l == 0 {
                continue;
            }
            let len = l as u32;
            let c = next_code[len as usize];
            next_code[len as usize] += 1;
            // Reverse bits for LSB-first DEFLATE bit stream
            let rev = (c.reverse_bits() >> (32 - len)) as usize;
            let step = 1usize << len;
            let entry = ((sym as u32) << 4) | len;
            let mut idx = rev;
            while idx < table_len {
                fast[idx] = entry;
                idx += step;
            }
        }
        Self { max_bits, fast }
    }

    #[inline]
    fn decode(&self, br: &mut BitReader<'_>) -> u32 {
        if br.bits < self.max_bits {
            br.fill();
        }
        let mask = (1u64 << self.max_bits) - 1;
        let e = self.fast[(br.buf & mask) as usize];
        let len = e & 0xF;
        debug_assert!(len > 0, "invalid Huffman code");
        br.buf >>= len;
        br.bits -= len;
        e >> 4
    }
}

const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
    131, 163, 195, 227, 258,
];
const LEN_EXTRA: [u32; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u32; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];
const CL_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

fn zlib_decompress(src: &[u8], out: &mut Vec<u8>) {
    assert!(src.len() >= 6, "short zlib stream");
    let cmf = src[0];
    let flg = src[1];
    assert_eq!(cmf & 0x0F, 8, "not deflate");
    assert_eq!(((cmf as u16) * 256 + (flg as u16)) % 31, 0, "bad zlib header");
    let start = if (flg & 0x20) != 0 { 6 } else { 2 };
    let mut br = BitReader::new(&src[start..]);
    out.clear();

    let fixed_lit = || {
        let mut l = [0u8; 288];
        l[0..144].fill(8);
        l[144..256].fill(9);
        l[256..280].fill(7);
        l[280..288].fill(8);
        HuffTable::build(&l)
    };
    let fixed_dist = || {
        let d = [5u8; 32];
        HuffTable::build(&d)
    };

    loop {
        let bfinal = br.read(1);
        let btype = br.read(2);
        match btype {
            0 => {
                br.align_byte();
                let len = br.read(16) as usize;
                let _nlen = br.read(16);
                br.read_bytes(out, len);
            }
            1 | 2 => {
                let (lt, dt) = if btype == 1 {
                    (fixed_lit(), fixed_dist())
                } else {
                    let hlit = br.read(5) as usize + 257;
                    let hdist = br.read(5) as usize + 1;
                    let hclen = br.read(4) as usize + 4;
                    let mut cl_lens = [0u8; 19];
                    for i in 0..hclen {
                        cl_lens[CL_ORDER[i]] = br.read(3) as u8;
                    }
                    let cl_tab = HuffTable::build(&cl_lens);
                    let total = hlit + hdist;
                    let mut lens = vec![0u8; total];
                    let mut i = 0usize;
                    while i < total {
                        let s = cl_tab.decode(&mut br);
                        match s {
                            0..=15 => {
                                lens[i] = s as u8;
                                i += 1;
                            }
                            16 => {
                                let rep = br.read(2) as usize + 3;
                                let prev = lens[i - 1];
                                lens[i..i + rep].fill(prev);
                                i += rep;
                            }
                            17 => {
                                let rep = br.read(3) as usize + 3;
                                i += rep;
                            }
                            18 => {
                                let rep = br.read(7) as usize + 11;
                                i += rep;
                            }
                            _ => panic!("bad code length symbol {s}"),
                        }
                    }
                    (
                        HuffTable::build(&lens[..hlit]),
                        HuffTable::build(&lens[hlit..]),
                    )
                };
                loop {
                    let sym = lt.decode(&mut br);
                    if sym < 256 {
                        out.push(sym as u8);
                    } else if sym == 256 {
                        break;
                    } else {
                        let li = (sym - 257) as usize;
                        let len = LEN_BASE[li] as usize + br.read(LEN_EXTRA[li]) as usize;
                        let di = dt.decode(&mut br) as usize;
                        let dist = DIST_BASE[di] as usize + br.read(DIST_EXTRA[di]) as usize;
                        let start_idx = out.len() - dist;
                        if dist >= len {
                            out.extend_from_within(start_idx..start_idx + len);
                        } else {
                            for k in 0..len {
                                let b = out[start_idx + k];
                                out.push(b);
                            }
                        }
                    }
                }
            }
            _ => panic!("invalid deflate block type {btype}"),
        }
        if bfinal != 0 {
            break;
        }
    }
}

// --- Minimal NBT reader ---

struct Nbt<'a> {
    data: &'a [u8],
    pos: usize,
}

#[allow(dead_code)]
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
    fn as_long_array(&self) -> Option<&[i64]> {
        match self {
            Tag::LongArray(v) => Some(v.as_slice()),
            _ => None,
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

fn format_palette_entry(entry: &HashMap<String, Tag>) -> String {
    let name = entry
        .get("Name")
        .and_then(Tag::as_str)
        .unwrap_or("minecraft:air");
    let Some(props) = entry.get("Properties").and_then(Tag::as_compound) else {
        return name.to_string();
    };
    if props.is_empty() {
        return name.to_string();
    }
    let mut kvs: Vec<(&str, &str)> = props
        .iter()
        .filter_map(|(k, v)| v.as_str().map(|s| (k.as_str(), s)))
        .collect();
    kvs.sort_unstable_by_key(|&(k, _)| k);
    let mut s = String::with_capacity(name.len() + 2 + kvs.len() * 14);
    s.push_str(name);
    s.push('[');
    for (i, (k, v)) in kvs.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(k);
        s.push('=');
        s.push_str(v);
    }
    s.push(']');
    s
}

fn parse_items(list: &[Tag]) -> Vec<ItemStack> {
    let mut out = Vec::new();
    for t in list {
        let Some(m) = t.as_compound() else { continue };
        let id = m.get("id").and_then(Tag::as_str).unwrap_or("");
        let count = m
            .get("count")
            .or_else(|| m.get("Count"))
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

const BTN_SCREEN_ON_OFF: Pos = Pos::new(-324, -62, -6);
const BTN_NEXT_IMAGE: Pos = Pos::new(-324, -61, -6);
const BTN_RESET: Pos = Pos::new(-332, -51, -6);

const SCREEN_X0: i32 = -512;
const SCREEN_X1: i32 = -135; // 378 subpixels = 126 RGB rows
const SCREEN_Z0: i32 = -680;
const SCREEN_Z1: i32 = -9; // 672 columns
const SCREEN_Y: i32 = 316;

fn snapshot_bulbs(sim: &Simulation) -> Vec<bool> {
    let w = (SCREEN_X1 - SCREEN_X0 + 1) as usize;
    let h = (SCREEN_Z1 - SCREEN_Z0 + 1) as usize;
    let mut out = vec![false; w * h];
    let world = sim.world();
    let reg = sim.registry();
    let mut is_lit = vec![false; reg.len()];
    for i in 0..reg.len() {
        let d = reg.descriptor(StateId(i as u16)).unwrap_or("");
        if d.contains("copper_bulb") && d.contains("lit=true") {
            is_lit[i] = true;
        }
    }
    for x in SCREEN_X0..=SCREEN_X1 {
        let rx = (x - SCREEN_X0) as usize;
        for z in SCREEN_Z0..=SCREEN_Z1 {
            let rz = (z - SCREEN_Z0) as usize;
            let s = world.get(Pos::new(x, SCREEN_Y, z));
            out[rx * h + rz] = is_lit.get(s.raw() as usize).copied().unwrap_or(false);
        }
    }
    out
}

fn print_ascii_preview(bulbs: &[bool]) {
    // Downsample 126 RGB rows x 672 cols into 21 x 84 ASCII brightness preview
    let w = (SCREEN_X1 - SCREEN_X0 + 1) as usize; // 378
    let h = (SCREEN_Z1 - SCREEN_Z0 + 1) as usize; // 672
    let rgb_rows = w / 3; // 126
    let ramp = b" .:-=+*#%@";
    let lit_total: usize = bulbs.iter().filter(|&&b| b).count();
    println!("  Screen lit subpixels: {lit_total} / {}", bulbs.len());
    if lit_total == 0 {
        return;
    }
    for pr in 0..21 {
        let r0 = pr * rgb_rows / 21;
        let r1 = (pr + 1) * rgb_rows / 21;
        let mut line = String::with_capacity(84);
        for pc in 0..84 {
            let c0 = pc * h / 84;
            let c1 = (pc + 1) * h / 84;
            let mut on = 0usize;
            let mut tot = 0usize;
            for r in r0..r1 {
                for ch in 0..3 {
                    let rx = r * 3 + ch;
                    for c in c0..c1 {
                        if bulbs[rx * h + c] {
                            on += 1;
                        }
                        tot += 1;
                    }
                }
            }
            let idx = (on * (ramp.len() - 1) + tot / 2) / tot.max(1);
            line.push(ramp[idx] as char);
        }
        println!("  |{line}|");
    }
}

fn write_rgb_ppm(path: &str, bulbs: &[bool]) {
    let w = (SCREEN_X1 - SCREEN_X0 + 1) as usize; // 378 = 126 RGB rows
    let h = (SCREEN_Z1 - SCREEN_Z0 + 1) as usize; // 672 columns
    let rows = w / 3;
    // x%3: (-512 - -512)%3=0 -> check actual block: (-320)%3==1 -> green, (-319)%3==2 -> red, (-318)%3==0 -> blue
    // Map (-512+rx) modulo 3: -512 mod 3 = 1 (green), -511 = 2 (red), -510 = 0 (blue).
    let mut rgb = Vec::with_capacity(rows * h * 3 + 32);
    let header = format!("P6\n{h} {rows}\n255\n");
    rgb.extend_from_slice(header.as_bytes());
    for r in 0..rows {
        for c in 0..h {
            let mut rv = 0u8;
            let mut gv = 0u8;
            let mut bv = 0u8;
            for ch in 0..3 {
                let rx = r * 3 + ch;
                let wx = SCREEN_X0 + rx as i32;
                let lit = bulbs[rx * h + c];
                if lit {
                    match wx.rem_euclid(3) {
                        2 => rv = 255, // waxed_copper_bulb
                        1 => gv = 255, // waxed_weathered_copper_bulb
                        _ => bv = 255, // waxed_oxidized_copper_bulb
                    }
                }
            }
            rgb.push(rv);
            rgb.push(gv);
            rgb.push(bv);
        }
    }
    let _ = fs::write(path, rgb);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let world_dir = args
        .get(1)
        .map(String::as_str)
        .unwrap_or("/Users/harrison/.gemini/antigravity-cli/brain/c9e702a7-d256-473b-b401-db4ffda63e8c/scratch/big_tv_b7/BIG tv b7");
    let ticks: u64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(100);
    let action = args.get(3).map(String::as_str).unwrap_or("both");
    let ppm_path = args.get(4).map(String::as_str);

    let t_total = Instant::now();
    // Full non-air TV footprint across r.-1.-1, r.-1.-2, r.-2.-1, r.-2.-2
    let bounds = Bounds::new(Pos::new(-688, -64, -688), Pos::new(-1, 319, -1));
    println!(
        "Allocating BIG TV b7 Simulation: bounds={bounds:?}, vol={} cells ({:.1} MB/world)...",
        bounds.volume(),
        (bounds.volume() as f64) * 2.0 / (1024.0 * 1024.0)
    );
    let mut sim = Simulation::new(bounds);
    sim.set_data_version(4671); // Minecraft 1.21.11

    let region_files = ["r.-1.-1.mca", "r.-1.-2.mca", "r.-2.-1.mca", "r.-2.-2.mca"];
    let mut desc_cache: HashMap<String, StateId> = HashMap::new();
    desc_cache.insert("minecraft:air".to_string(), StateId::AIR);
    let mut raw_chunk = Vec::with_capacity(1 << 20);
    let mut chunks_loaded = 0usize;
    let mut non_air = 0usize;
    let mut comp_count = 0usize;
    let mut inv_count = 0usize;
    let mut hopper_pos = Vec::new();
    let mut pal_ids = Vec::with_capacity(64);
    let mut idx_buf = vec![0usize; 4096];

    for rf in &region_files {
        let path = Path::new(world_dir).join("region").join(rf);
        let data = fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let t_r = Instant::now();
        let mut r_chunks = 0usize;
        for cidx in 0..1024usize {
            let loc = u32::from_be_bytes(data[cidx * 4..cidx * 4 + 4].try_into().unwrap());
            let off = ((loc >> 8) as usize) * 4096;
            let cnt = (loc & 0xFF) as usize;
            if off == 0 || cnt == 0 || off + 5 > data.len() {
                continue;
            }
            let length = u32::from_be_bytes(data[off..off + 4].try_into().unwrap()) as usize;
            let ctype = data[off + 4];
            if ctype != 2 || off + 4 + length > data.len() {
                continue;
            }
            zlib_decompress(&data[off + 5..off + 4 + length], &mut raw_chunk);
            let mut nbt = Nbt {
                data: &raw_chunk,
                pos: 0,
            };
            let rt = nbt.u8();
            let _name = nbt.string();
            let root_tag = nbt.read_tag(rt);
            let Some(root) = root_tag.as_compound() else { continue };
            let cx = root.get("xPos").and_then(Tag::as_i32).unwrap_or(0);
            let cz = root.get("zPos").and_then(Tag::as_i32).unwrap_or(0);
            let x0 = cx * 16;
            let z0 = cz * 16;
            if x0 + 15 < bounds.min.x
                || x0 > bounds.max.x
                || z0 + 15 < bounds.min.z
                || z0 > bounds.max.z
            {
                continue;
            }
            let Some(sections) = root.get("sections").and_then(Tag::as_list) else {
                continue;
            };
            {
                let (reg, world) = sim.registry_and_world_mut();
                for sec_tag in sections {
                    let Some(sec) = sec_tag.as_compound() else { continue };
                    let sy = sec.get("Y").and_then(Tag::as_i32).unwrap_or(0);
                    let y0 = sy * 16;
                    if y0 + 15 < bounds.min.y || y0 > bounds.max.y {
                        continue;
                    }
                    let Some(bs) = sec.get("block_states").and_then(Tag::as_compound) else {
                        continue;
                    };
                    let Some(pal) = bs.get("palette").and_then(Tag::as_list) else {
                        continue;
                    };
                    if pal.is_empty() {
                        continue;
                    }
                    pal_ids.clear();
                    let mut all_air = true;
                    for entry_tag in pal {
                        let Some(entry) = entry_tag.as_compound() else {
                            pal_ids.push(StateId::AIR);
                            continue;
                        };
                        let desc = format_palette_entry(entry);
                        let sid = if let Some(&cached) = desc_cache.get(&desc) {
                            cached
                        } else {
                            let id = reg
                                .intern(&desc)
                                .unwrap_or_else(|e| panic!("intern {desc}: {e:?}"));
                            desc_cache.insert(desc, id);
                            id
                        };
                        if sid != StateId::AIR {
                            all_air = false;
                        }
                        pal_ids.push(sid);
                    }
                    if all_air {
                        continue;
                    }
                    if pal_ids.len() == 1 {
                        let sid = pal_ids[0];
                        for ly in 0..16 {
                            let y = y0 + ly;
                            for lz in 0..16 {
                                let z = z0 + lz;
                                for lx in 0..16 {
                                    world.set(Pos::new(x0 + lx, y, z), sid);
                                }
                            }
                        }
                        non_air += 4096;
                    } else if let Some(longs) = bs.get("data").and_then(Tag::as_long_array) {
                        let bpe = ((pal_ids.len() - 1).max(1) as u32)
                            .ilog2()
                            .saturating_add(1)
                            .max(4) as usize;
                        let per_long = 64 / bpe;
                        let mask = (1u64 << bpe) - 1;
                        let mut i = 0usize;
                        for &l in longs {
                            let mut u = l as u64;
                            for _ in 0..per_long {
                                if i >= 4096 {
                                    break;
                                }
                                idx_buf[i] = (u & mask) as usize;
                                u >>= bpe;
                                i += 1;
                            }
                        }
                        for i in 0..4096usize {
                            let sid = pal_ids[idx_buf[i]];
                            if sid != StateId::AIR {
                                let lx = (i & 15) as i32;
                                let lz = ((i >> 4) & 15) as i32;
                                let ly = (i >> 8) as i32;
                                world.set(Pos::new(x0 + lx, y0 + ly, z0 + lz), sid);
                                non_air += 1;
                            }
                        }
                    }
                }
            }
            if let Some(bes) = root.get("block_entities").and_then(Tag::as_list) {
                for be_tag in bes {
                    let Some(m) = be_tag.as_compound() else { continue };
                    let (Some(x), Some(y), Some(z)) = (
                        m.get("x").and_then(Tag::as_i32),
                        m.get("y").and_then(Tag::as_i32),
                        m.get("z").and_then(Tag::as_i32),
                    ) else {
                        continue;
                    };
                    let p = Pos::new(x, y, z);
                    if !bounds.contains(p) {
                        continue;
                    }
                    let id = m.get("id").and_then(Tag::as_str).unwrap_or("");
                    sim.mark_block_entity(p);
                    if id == "minecraft:comparator" {
                        let sig = m.get("OutputSignal").and_then(Tag::as_i32).unwrap_or(0) as u8;
                        sim.set_comparator_output(p, sig);
                        comp_count += 1;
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
                        inv_count += 1;
                        if id == "minecraft:hopper" {
                            hopper_pos.push(p);
                        }
                    }
                }
            }
            r_chunks += 1;
            chunks_loaded += 1;
        }
        println!(
            "  loaded {rf}: {r_chunks} chunks in {:.2}s",
            t_r.elapsed().as_secs_f64()
        );
    }

    mc_tick::intern_companions(sim.registry_mut());
    {
        let mut table = std::mem::take(sim.behaviours_mut());
        mc_tick::register_all(sim.registry_mut(), &mut table);
        *sim.behaviours_mut() = table;
    }
    if let Some(report) = sim.unknown_report() {
        println!("\nUNKNOWN BLOCKS REPORT:\n{report}");
    } else {
        println!("\nUNKNOWN BLOCKS REPORT: none (100% known!)");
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
    for p in hopper_pos {
        sim.add_block_entity_ticker(p);
    }
    sim.set_sim_bounds(Some(bounds));
    sim.discard_recording();
    println!(
        "BIG TV b7 loaded in {:.2}s: {chunks_loaded} chunks, {non_air} non-air blocks, {comp_count} comps, {inv_count} containers, palette={}",
        t_total.elapsed().as_secs_f64(),
        sim.registry().len()
    );

    println!("\nControl buttons:");
    for (label, p) in [
        ("Screen On/Off", BTN_SCREEN_ON_OFF),
        ("Next Image", BTN_NEXT_IMAGE),
        ("Reset", BTN_RESET),
    ] {
        println!(
            "  {label:14} {p:?}: {}",
            sim.registry().descriptor(sim.world().get(p)).unwrap_or("?")
        );
    }

    let bulbs0 = snapshot_bulbs(&sim);
    let lit0 = bulbs0.iter().filter(|&&b| b).count();
    println!("Initial screen (y={SCREEN_Y}, x={SCREEN_X0}..{SCREEN_X1}, z={SCREEN_Z0}..{SCREEN_Z1}): {lit0}/{} lit", bulbs0.len());

    let mut phase_ns = [0u64; 10];
    let mut total_writes = 0usize;
    let mut prev_bulbs = bulbs0;
    let mut total_bulb_changes = 0usize;

    let t_run = Instant::now();
    for t in 0..ticks {
        match action {
            "on" if t == 0 => {
                println!("  t=0: Pressing Screen On/Off {BTN_SCREEN_ON_OFF:?}");
                sim.use_block(BTN_SCREEN_ON_OFF);
            }
            "next" if t == 0 => {
                println!("  t=0: Pressing Next Image {BTN_NEXT_IMAGE:?}");
                sim.use_block(BTN_NEXT_IMAGE);
            }
            "reset" if t == 0 => {
                println!("  t=0: Pressing Reset {BTN_RESET:?}");
                sim.use_block(BTN_RESET);
            }
            "both" if t == 0 => {
                println!("  t=0: Pressing Next Image {BTN_NEXT_IMAGE:?}");
                sim.use_block(BTN_NEXT_IMAGE);
            }
            "both" if t == 10 => {
                println!("  t=10: Pressing Screen On/Off {BTN_SCREEN_ON_OFF:?}");
                sim.use_block(BTN_SCREEN_ON_OFF);
            }
            _ => {}
        }
        let gen_before = sim.world().state_gen();
        let stop = sim.step_profiled(&mut phase_ns);
        let w = (sim.world().state_gen() - gen_before) as usize;
        total_writes += w;
        if stop != StopReason::Completed {
            println!("  STOP at tick {t}: {stop:?}");
            break;
        }
        if (t + 1) % 20 == 0 || t + 1 == ticks {
            let cur = snapshot_bulbs(&sim);
            let diff = cur
                .iter()
                .zip(prev_bulbs.iter())
                .filter(|(a, b)| a != b)
                .count();
            total_bulb_changes += diff;
            let lit = cur.iter().filter(|&&b| b).count();
            println!(
                "  tick {:4}: writes={w:8} | total_writes={total_writes:9} | lit={lit:6} | diff={diff:6}",
                t + 1
            );
            prev_bulbs = cur;
        }
    }
    let elapsed = t_run.elapsed().as_secs_f64();
    let tps = ticks as f64 / elapsed;
    println!(
        "\n=== BIG TV b7 SUMMARY ===\n\
         Ran {ticks} ticks in {elapsed:.3}s ({tps:.1} TPS, {:.1}x vanilla 20 TPS)\n\
         Total state writes: {total_writes} | Total screen bulb changes (20t cadence): {total_bulb_changes}",
        tps / 20.0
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
    print_ascii_preview(&prev_bulbs);
    if let Some(p) = ppm_path {
        write_rgb_ppm(p, &prev_bulbs);
        println!("Saved RGB PPM frame to {p}");
    }
}
