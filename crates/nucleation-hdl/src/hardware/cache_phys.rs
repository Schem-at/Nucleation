//! Compact, pure-procedural 32-bit Direct-Mapped L1 Data Cache tile for RV32I/IM.
//!
//! Built directly from procedural [`Memory`] arrays (no BLIF routing):
//! - **Data array**: `Memory::ram().word_width(word_width).depth(lines)` (standard 2-block Y-pitch
//!   buses matching the RV32I datapath: `wdata[0..W]` at `y = 2*b` west, `rdata[0..W]` at `y = 2*b` east).
//! - **Tag + Valid array**: `Memory::ram().word_width(tag_bits + 1).depth(lines).interleaved()`,
//!   compact 2-block-X-pitch bank positioned north of the data bank so tag+valid lookup completes
//!   faster than the 32-bit data read.
//! - **Tag Comparator + Valid Gate**: Planar two-comparator subtract XOR per tag bit (`y = 2*b`)
//!   feeding a repeater-free vertical glass mismatch OR-stair up to `y = 2*tag_bits`, where a single
//!   subtract comparator computes `hit = stored_valid & !any_mismatch`.
//!
//! # Exposed Tile Ports (all LSB-first)
//! - Inputs:
//!   - `clk[1]` — rising-edge capture clock (equal-length symmetric distribution to data & meta banks)
//!   - `addr[addr_bits]` — `addr[0..index_bits]` = line index, `addr[index_bits..addr_bits]` = tag
//!   - `wdata[word_width]` — write/fill data word at `y = 2*bit`
//!   - `we[1]` — line fill/write enable (updates data + tag + `valid = 1` on rising `clk`)
//!   - `invalidate[1]` — clears `valid = 0` on the indexed line on rising `clk` (takes priority over `we`)
//! - Outputs:
//!   - `rdata[word_width]` — combinational read word at `y = 2*bit`
//!   - `hit[1]` — combinational cache hit (`stored_valid && stored_tag == req_tag`)

use crate::{
    components::{Bit, Component},
    hardware::{Hardware, Memory, Point, Tile},
    pla::{repeater, DUST, LEVER_OFF, TORCH},
    HdlError,
};
use std::collections::BTreeMap;

const FLOOR: &str = "minecraft:light_gray_concrete";
const GLASS: &str = "minecraft:glass";
const SOLID: &str = "minecraft:orange_concrete";

fn err(msg: impl Into<String>) -> HdlError {
    HdlError::Layout(msg.into())
}

fn face(a: Point, b: Point) -> &'static str {
    match (b.0 - a.0, b.2 - a.2) {
        (1, 0) => "west",
        (-1, 0) => "east",
        (0, 1) => "north",
        (0, -1) => "south",
        _ => unreachable!("non-cardinal step {a:?} -> {b:?}"),
    }
}

struct Board(Tile);

impl Board {
    fn put(&mut self, p: Point, b: &str) -> Result<(), HdlError> {
        if let Some(prev) = self.0.build.cells.insert(p, b.to_owned()) {
            return Err(err(format!("cache collision at {p:?}: {prev} vs {b}")));
        }
        Ok(())
    }

    fn on(&mut self, (x, y, z): Point, b: &str) -> Result<(), HdlError> {
        self.put((x, y - 1, z), GLASS)?;
        self.put((x, y, z), b)
    }

    fn on_solid(&mut self, (x, y, z): Point, b: &str) -> Result<(), HdlError> {
        self.put((x, y - 1, z), FLOOR)?;
        self.put((x, y, z), b)
    }

    fn dust(&mut self, p: Point, label: &str) -> Result<(), HdlError> {
        self.on(p, DUST)?;
        self.0.build.labels.insert(p, label.to_owned());
        Ok(())
    }

    fn lever(&mut self, p: Point) -> Result<(), HdlError> {
        self.on_solid(p, LEVER_OFF)
    }

    fn replace_lever(&mut self, p: Point, b: &str) -> Result<(), HdlError> {
        let old = self
            .0
            .build
            .cells
            .remove(&p)
            .ok_or_else(|| err(format!("missing child lever at {p:?}")))?;
        if !old.starts_with("minecraft:lever") {
            return Err(err(format!("expected lever at {p:?}, found {old}")));
        }
        let (x, y, z) = p;
        self.0
            .build
            .cells
            .entry((x, y - 1, z))
            .or_insert_with(|| FLOOR.to_owned());
        self.put(p, b)
    }

    /// Route an orthogonal 3D wire along `points` with automatic repeater spacing.
    ///
    /// - `first`: place a repeater on step 1 (isolates from upstream junction / trunk).
    /// - `last`: place a repeater on the final step (replaces a child lever if present).
    fn path(
        &mut self,
        label: &str,
        points: &[Point],
        first: bool,
        last: bool,
        span: usize,
    ) -> Result<(), HdlError> {
        let mut steps = vec![points[0]];
        for pair in points.windows(2) {
            let [(x, y, z), (a, b, c)] = [pair[0], pair[1]];
            let n = (x - a).abs() + (z - c).abs();
            if (x != a && z != c) || (b - y).abs() > n {
                return Err(err(format!("invalid segment in {label}: {pair:?}")));
            }
            for j in 1..=n {
                steps.push((
                    x + (a - x).signum() * j,
                    y + (b - y).signum() * j.min((b - y).abs()),
                    z + (c - z).signum() * j,
                ));
            }
        }
        let mut age = 0usize;
        for j in 1..steps.len() {
            let p = steps[j];
            let prev = steps[j - 1];
            let end = j + 1 == steps.len();
            let next = if end { p } else { steps[j + 1] };
            let straight = end || face(prev, p) == face(p, next);
            let flat = prev.1 == p.1 && next.1 == p.1;
            let drive = (j == 1 && first) || (end && last);
            if drive && (!flat || !straight) {
                return Err(err(format!("non-flat/non-straight drive in {label} at {p:?}")));
            }
            let two_ahead_ramp = j + 2 < steps.len() && steps[j + 2].1 != p.1;
            let block = if drive
                || (flat && straight && (age >= span || (two_ahead_ramp && age >= 4)))
            {
                age = 0;
                repeater(face(prev, p))
            } else {
                age += 1;
                if age > 15 {
                    return Err(err(format!("wire {label} exceeded strength 15 at {p:?}")));
                }
                self.0.build.labels.insert(p, label.to_owned());
                DUST.to_owned()
            };
            if end
                && last
                && self
                    .0
                    .build
                    .cells
                    .get(&p)
                    .is_some_and(|s| s.starts_with("minecraft:lever"))
            {
                self.replace_lever(p, &block)?;
            } else {
                // Solid floor is required on downward steps; glass isolates flat/upward runs.
                let floor = if next.1 < p.1 || prev.1 > p.1 {
                    FLOOR
                } else {
                    GLASS
                };
                self.put((p.0, p.1 - 1, p.2), floor)?;
                self.put(p, &block)?;
            }
        }
        Ok(())
    }
}

/// Configurable direct-mapped L1 data cache with pure procedural redstone layout.
///
/// Defaults to 16 lines (4-bit index), 8-bit word address (4-bit tag + 4-bit index = 1 KB
/// byte-addressed / 256-word address space), and 32-bit data words.
#[derive(Debug, Clone, Copy)]
pub struct CachePhys {
    lines: usize,
    addr_bits: usize,
    word_width: usize,
}

impl Default for CachePhys {
    fn default() -> Self {
        Self::new()
    }
}

impl CachePhys {
    /// Default 16-line, 8-bit word address (4-bit tag + 4-bit index), 32-bit word L1 cache.
    pub fn new() -> Self {
        Self {
            lines: 16,
            addr_bits: 8,
            word_width: 32,
        }
    }

    /// Power-of-two number of cache lines (`2..=64`).
    pub fn lines(mut self, lines: usize) -> Self {
        self.lines = lines;
        self
    }

    /// Total word-address width (`index_bits + 1 ..= index_bits + 6`).
    pub fn address_width(mut self, bits: usize) -> Self {
        self.addr_bits = bits;
        self
    }

    /// Data word width in bits (`1..=64`, default `32`).
    pub fn word_width(mut self, bits: usize) -> Self {
        self.word_width = bits;
        self
    }

    fn validate(self) -> Result<(usize, usize), HdlError> {
        if !(2..=64).contains(&self.lines) || !self.lines.is_power_of_two() {
            return Err(HdlError::Parse(
                "cache lines must be a power of two in 2..=64".into(),
            ));
        }
        let index_bits = self.lines.trailing_zeros() as usize;
        if self.addr_bits <= index_bits {
            return Err(HdlError::Parse(
                "address width must exceed index bits to leave >= 1 tag bit".into(),
            ));
        }
        let tag_bits = self.addr_bits - index_bits;
        if tag_bits > 6 {
            return Err(HdlError::Unsupported(
                "interleaved tag+valid bank supports 1..=6 tag bits (+1 valid <= 7 bits)".into(),
            ));
        }
        if !(1..=64).contains(&self.word_width) {
            return Err(HdlError::Unsupported(
                "word width must be in 1..=64".into(),
            ));
        }
        Ok((index_bits, tag_bits))
    }

    /// Build both a structural HDL [`Component`] and its checked procedural [`Tile`].
    pub fn build(self) -> Result<Hardware, HdlError> {
        let (index_bits, tag_bits) = self.validate()?;
        let mut c = Component::new("direct_mapped_cache")?;
        let clk = c.input("clk", 1)?[0];
        let addr = c.input("addr", self.addr_bits)?;
        let wdata = c.input("wdata", self.word_width)?;
        let we = c.input("we", 1)?[0];
        let invalidate = c.input("invalidate", 1)?[0];
        let (index, req_tag) = addr.split_at(index_bits);

        let mut data_rows = Vec::with_capacity(self.lines);
        let mut tag_rows = Vec::with_capacity(self.lines);
        let mut valid_bits = Vec::with_capacity(self.lines);
        for j in 0..self.lines {
            data_rows.push(c.state(&format!("data{j}"), clk, &vec![false; self.word_width])?);
            tag_rows.push(c.state(&format!("tag{j}"), clk, &vec![false; tag_bits])?);
            valid_bits.push(c.state(&format!("valid{j}"), clk, &[false])?[0]);
        }

        let rdata = select_word(&mut c, "rd", &data_rows, index)?;
        let rtag = select_word(&mut c, "rt", &tag_rows, index)?;
        let rvalid_rows: Vec<Vec<Bit>> = valid_bits.iter().map(|&b| vec![b]).collect();
        let rvalid = select_word(&mut c, "rv", &rvalid_rows, index)?[0];

        let mut eq = vec![rvalid];
        for (i, (&a, &b)) in req_tag.iter().zip(&rtag).enumerate() {
            eq.push(c.lut(&format!("teq{i}"), [a, b], |[x, y]| x == y)?);
        }
        let mut hit = eq[0];
        for (i, &m) in eq.iter().enumerate().skip(1) {
            hit = c.lut(&format!("hand{i}"), [hit, m], |[x, y]| x && y)?;
        }

        c.output("rdata", &rdata)?;
        c.output("hit", &[hit])?;

        let meta_we = c.lut("meta_we", [we, invalidate], |[w, inv]| w || inv)?;
        let valid_in = c.lut("valid_in", [invalidate], |[inv]| !inv)?;
        let data_en = decode_enables(&mut c, "den", we, index)?;
        let meta_en = decode_enables(&mut c, "men", meta_we, index)?;

        for j in 0..self.lines {
            let mut next_data = Vec::with_capacity(self.word_width);
            for i in 0..self.word_width {
                next_data.push(c.lut(
                    &format!("nd{j}_{i}"),
                    [data_en[j], data_rows[j][i], wdata[i]],
                    |[e, old, new]| if e { new } else { old },
                )?);
            }
            c.next(&data_rows[j], &next_data)?;

            let mut next_tag = Vec::with_capacity(tag_bits);
            for i in 0..tag_bits {
                next_tag.push(c.lut(
                    &format!("nt{j}_{i}"),
                    [meta_en[j], tag_rows[j][i], req_tag[i]],
                    |[e, old, new]| if e { new } else { old },
                )?);
            }
            c.next(&tag_rows[j], &next_tag)?;

            let next_v = c.lut(
                &format!("nv{j}"),
                [meta_en[j], valid_bits[j], valid_in],
                |[e, old, new]| if e { new } else { old },
            )?;
            c.next(&[valid_bits[j]], &[next_v])?;
        }

        Hardware::new(c, move || generate(self))
    }

    /// Generate the procedural redstone [`Tile`] directly.
    pub fn tile(self) -> Result<Tile, HdlError> {
        self.build()?.tile()
    }
}

fn select_word(
    c: &mut Component,
    prefix: &str,
    rows: &[Vec<Bit>],
    sel: &[Bit],
) -> Result<Vec<Bit>, HdlError> {
    let mut cur = rows.to_vec();
    for (lvl, &s) in sel.iter().enumerate() {
        let mut next = Vec::with_capacity(cur.len() / 2);
        for (j, pair) in cur.chunks_exact(2).enumerate() {
            let mut word = Vec::with_capacity(pair[0].len());
            for (i, (&lo, &hi)) in pair[0].iter().zip(&pair[1]).enumerate() {
                word.push(c.lut(
                    &format!("{prefix}_{lvl}_{j}_{i}"),
                    [s, lo, hi],
                    |[ch, a, b]| if ch { b } else { a },
                )?);
            }
            next.push(word);
        }
        cur = next;
    }
    Ok(cur.remove(0))
}

fn decode_enables(
    c: &mut Component,
    prefix: &str,
    en: Bit,
    sel: &[Bit],
) -> Result<Vec<Bit>, HdlError> {
    let mut cur = vec![en];
    for (lvl, &bit) in sel.iter().enumerate().rev() {
        let mut next = Vec::with_capacity(cur.len() * 2);
        for (j, parent) in cur.into_iter().enumerate() {
            for side in 0..2 {
                next.push(c.lut(
                    &format!("{prefix}_{lvl}_{j}_{side}"),
                    [parent, bit],
                    |[a, v]| a && v == (side == 1),
                )?);
            }
        }
        cur = next;
    }
    Ok(cur)
}

fn generate(cfg: CachePhys) -> Result<Tile, HdlError> {
    let (index_bits, tag_bits) = cfg.validate()?;
    let meta_width = tag_bits + 1;

    // 1) Instantiate procedural Memory sub-tiles:
    //    - `data`: standard 2-block-Y-pitch RAM (`wdata` west, `rdata` east at `y = 2*b`)
    //    - `meta`: compact 2-block-X-pitch interleaved RAM holding `tag[0..T]` + `valid` at bit `T`
    let data_tile = Memory::ram()
        .word_width(cfg.word_width)
        .depth(cfg.lines)
        .read_ports(1)
        .write_ports(1)
        .build()?
        .tile()?;
    let meta_tile = Memory::ram()
        .word_width(meta_width)
        .depth(cfg.lines)
        .read_ports(1)
        .write_ports(1)
        .interleaved()
        .build()?
        .tile()?;

    // Place `data` at origin (Z = -2 .. 6 + 4*index_bits) and `meta` north of it with 5-block gap.
    let z_meta = -(4 * index_bits as i32 + 14);
    let mut b = Board(Tile::default());
    b.0.place("data", &data_tile, (0, 0, 0))?;
    b.0.place("meta", &meta_tile, (0, 0, z_meta))?;

    // Collect child port coordinates before clearing internal port map.
    let data_clk = b.0.inputs["data.clk"][0];
    let meta_clk = b.0.inputs["meta.clk"][0];
    let data_en = b.0.inputs["data.enable"][0];
    let meta_en = b.0.inputs["meta.enable"][0];
    let data_waddr = b.0.inputs["data.write_addr"].clone();
    let meta_waddr = b.0.inputs["meta.write_addr"].clone();
    let data_raddr = b.0.inputs["data.read_addr0"].clone();
    let meta_raddr = b.0.inputs["meta.read_addr0"].clone();
    let wdata_pins = b.0.inputs["data.data"].clone();
    let meta_data_pins = b.0.inputs["meta.data"].clone();
    let rdata_pins = b.0.outputs["data.q0"].clone();
    let meta_q0 = b.0.outputs["meta.q0"].clone();

    // 2) Symmetric clock distribution (`clk`) at `x = -15, y = -22` (underneath `we` and address tracks).
    //    Both `data.clk` (z = +3) and `meta.clk` (z = z_meta + 3) are equidistant from `z_clk_mid`
    //    so clock skew between data and tag+valid banks is 0 game ticks.
    let z_clk_mid = (data_clk.2 + meta_clk.2) / 2;
    let x_clk = -16;
    let y_clk = -22;
    let clk_pin = (x_clk - 2, y_clk, z_clk_mid);
    b.lever(clk_pin)?;
    b.on((x_clk - 1, y_clk, z_clk_mid), &repeater("west"))?;
    b.dust((x_clk, y_clk, z_clk_mid), "clk")?;
    for dst in [data_clk, meta_clk] {
        // Replace child clk lever with unlabeled dust so both branches of the pulse generator
        // receive power without DRC crosstalk with internal tile dust.
        b.replace_lever(dst, DUST)?;
        b.path(
            "clk",
            &[
                (x_clk, y_clk, z_clk_mid),
                (x_clk, y_clk, dst.2),
                (x_clk + 2, y_clk, dst.2),
                (x_clk + 9, -15, dst.2),
                (dst.0 - 1, -15, dst.2),
            ],
            false,
            true,
            10,
        )?;
    }

    // 3) Write-enable (`we`) and `invalidate` at `y = -19`, `x = -16` (above `clk` at `y = -22`):
    //    - `data.enable = we`
    //    - `meta.enable = we | invalidate` (wire-ORed at `(-16, -19, meta_en.2)`)
    //    - `meta.data[tag_bits]` (`valid_in`) = `!invalidate` (via 1x1 vertical torch tower at `(-8, y, z_meta - 2)`)
    let x_we = -16;
    let y_we = -19;
    let we_pin = (x_we - 2, y_we, data_en.2);
    b.lever(we_pin)?;
    b.on((x_we - 1, y_we, data_en.2), &repeater("west"))?;
    b.dust((x_we, y_we, data_en.2), "we")?;

    // `we` -> `data.enable`: flat lead, climb 4 steps (-14..-10 -> -19..-15), drive straight into `data_en` (-5, -15, 6).
    b.path(
        "we_data",
        &[
            (x_we, y_we, data_en.2),
            (x_we + 2, y_we, data_en.2),
            (x_we + 6, -15, data_en.2),
            data_en,
        ],
        true,
        true,
        11,
    )?;

    // Wire-OR junction for `meta.enable = we | invalidate` at `(x_we, y_we, meta_en.2)`:
    b.dust((x_we, y_we, meta_en.2), "meta_en")?;
    b.path(
        "we",
        &[(x_we, y_we, data_en.2), (x_we, y_we, meta_en.2 + 1)],
        false,
        true,
        11,
    )?;

    let inv_z = z_meta - 2; // 2 blocks north of meta.data (z_meta), 6 blocks north of meta_en
    let inv_pin = (x_we - 2, y_we, inv_z);
    b.lever(inv_pin)?;
    b.on((x_we - 1, y_we, inv_z), &repeater("west"))?;
    b.dust((x_we, y_we, inv_z), "inv")?;

    // `invalidate` -> south into wire-OR junction `(x_we, y_we, meta_en.2)` via repeater at `(x_we, y_we, meta_en.2 - 1)`:
    b.path(
        "inv",
        &[(x_we, y_we, inv_z), (x_we, y_we, meta_en.2 - 1)],
        false,
        true,
        11,
    )?;

    // Combined `meta_en` -> climbs UP 4 blocks along `z = meta_en.2` directly into `meta_en` (`(-5, -15, meta_en.2)`):
    b.path(
        "meta_en",
        &[
            (x_we, y_we, meta_en.2),
            (x_we + 2, y_we, meta_en.2),
            (x_we + 6, -15, meta_en.2),
            meta_en,
        ],
        true,
        true,
        11,
    )?;

    // `invalidate` -> `!invalidate` vertical torch tower at `(-8, y, inv_z)` feeding `meta.data[tag_bits]` (`valid_in`):
    let valid_pin = meta_data_pins[tag_bits];
    let valid_y = valid_pin.1; // = 2 * tag_bits
    // Choose odd torch count so top torch at `y = valid_y` outputs `!invalidate`:
    //   y_base_solid = -17 when valid_y % 4 == 0 (e.g. tag_bits=4 -> valid_y=8 -> 13 torches, odd!)
    //   y_base_solid = -19 when valid_y % 4 == 2 (e.g. tag_bits=3 -> valid_y=6 -> 13 torches, odd!)
    let y_tower_base = if valid_y.rem_euclid(4) == 0 { -17 } else { -19 };
    let x_tower = -8;
    let climb = y_tower_base - y_we; // 0 or 2 steps up
    let mut inv_pts = vec![(x_we, y_we, inv_z), (x_we + 2, y_we, inv_z)];
    if climb > 0 {
        inv_pts.push((x_we + 2 + climb, y_tower_base, inv_z));
    }
    inv_pts.push((x_tower - 1, y_tower_base, inv_z));
    b.path("inv_tower_in", &inv_pts, true, true, 11)?;
    let mut y = y_tower_base;
    while y < valid_y {
        b.put((x_tower, y, inv_z), SOLID)?;
        b.put((x_tower, y + 1, inv_z), TORCH)?;
        y += 2;
    }
    debug_assert_eq!(y - 1, valid_y);
    // Tap top torch (`!invalidate`) at `(x_tower, valid_y, inv_z)` south to `z_meta`, then east into `meta.data[tag_bits]`:
    b.dust((x_tower, valid_y, inv_z + 1), "valid_in")?;
    b.dust((x_tower, valid_y, z_meta), "valid_in")?;
    b.path(
        "valid_in",
        &[(x_tower, valid_y, z_meta), valid_pin],
        true,
        true,
        11,
    )?;

    // 4) Index bus `addr[0..index_bits]` -> `data.read_addr0`, `meta.read_addr0`, `data.write_addr`, `meta.write_addr`.
    //    Each bit `i` runs its own Z-trunk at `x = x_idx`, `y = -9 - 2*i` (zero vertical crosstalk).
    //    Read branches climb along `z_r + 1` (always >= 2 blocks away from every `z_w`!) then jog 1 block north at `y = -9`.
    //    Write branches descend on solid floor along `z_w` to `y = -15`.
    let max_dy = 2 * (index_bits as i32 - 1).max(3); // 6 for 4 index bits
    let x_idx = -15 - max_dy; // -21 for 4 index bits
    let mut addr_pins = Vec::with_capacity(cfg.addr_bits);

    for i in 0..index_bits {
        let y_t = -9 - 2 * i as i32;
        let dr = data_raddr[i];
        let mr = meta_raddr[i];
        let dw = data_waddr[i];
        let mw = meta_waddr[i];
        let z_dr_lane = dr.2 + 1;
        let z_mr_lane = mr.2 + 1;
        // Midpoint lever sits halfway between northmost (`z_mr_lane`) and southmost (`dw.2`),
        // balancing read latency to both `meta` and `data`.
        let z_mid = (z_mr_lane + dw.2) / 2;
        // Avoid landing z_mid directly on an inner tap (z_mr_lane, mw.2, z_dr_lane, dw.2):
        debug_assert!(z_mid != mw.2 && z_mid != z_dr_lane);

        let pin = (x_idx - 2, y_t, z_mid);
        b.lever(pin)?;
        addr_pins.push(pin);
        b.on((x_idx - 1, y_t, z_mid), &repeater("west"))?;
        let lbl = format!("idx{i}");
        b.dust((x_idx, y_t, z_mid), &lbl)?;

        // North trunk arm (to `mw.2` and `z_mr_lane`) + South trunk arm (to `z_dr_lane` and `dw.2`).
        // Place repeaters manually at midpoints so tap coordinates are guaranteed to be DUST.
        for &(target_z, dir_face) in &[(z_mr_lane, "south"), (dw.2, "north")] {
            let step = (target_z - z_mid).signum();
            let dist = (target_z - z_mid).abs();
            let mut age = 0usize;
            for k in 1..=dist {
                let z = z_mid + step * k;
                let is_tap = z == z_mr_lane || z == mw.2 || z == z_dr_lane || z == dw.2;
                if !is_tap && age >= 8 {
                    b.on((x_idx, y_t, z), &repeater(dir_face))?;
                    age = 0;
                } else {
                    b.dust((x_idx, y_t, z), &lbl)?;
                    age += 1;
                    if age > 14 {
                        return Err(err(format!("index trunk {i} exceeded power at z={z}")));
                    }
                }
            }
        }

        // East branches to `meta.read_addr0[i]` and `data.read_addr0[i]` (along `z_r + 1`, climb UP to `y = -9`):
        let dy_up = -9 - y_t; // = 2*i >= 0
        for (suffix, dst, z_lane) in [("mr", mr, z_mr_lane), ("dr", dr, z_dr_lane)] {
            let b_lbl = format!("idx{i}_{suffix}");
            let mut pts = vec![(x_idx, y_t, z_lane), (x_idx + 2, y_t, z_lane)];
            if dy_up > 0 {
                pts.push((x_idx + 2 + dy_up, -9, z_lane));
            }
            pts.push((-7, -9, z_lane));
            pts.push((-7, -9, dst.2));
            pts.push(dst);
            b.path(&b_lbl, &pts, true, true, 12)?;
        }

        // East branches to `meta.write_addr[i]` and `data.write_addr[i]` (along `z_w`, descend/climb to `y = -15`):
        let dy_w = -15 - y_t; // <= 0 for i <= 3, > 0 if index_bits > 4
        for (suffix, dst) in [("mw", mw), ("dw", dw)] {
            let b_lbl = format!("idx{i}_{suffix}");
            let mut pts = vec![(x_idx, y_t, dst.2), (x_idx + 2, y_t, dst.2)];
            if dy_w != 0 {
                pts.push((x_idx + 2 + dy_w.abs(), -15, dst.2));
            }
            pts.push(dst);
            b.path(&b_lbl, &pts, true, true, 12)?;
        }
    }

    // 5) Tag bus `addr[index_bits..addr_bits]` -> `meta.data[0..tag_bits]` AND planar tag comparator.
    //    `meta` interleaved north rail is at `z_meta - 6`, so `z_tag_bus = z_meta - 8` is completely clear.
    let z_tag_bus = z_meta - 8;
    let x_tag_pin = -10;
    let x_meta_end = meta_q0[0].0; // 2*(lines-1) + 5 = 35 for 16 lines
    let x_cmp = x_meta_end + 5; // 40 for 16 lines

    // Comparator Z lanes (all within `z_meta - 4 .. z_meta + 2`, neatly tucked beside `meta`!):
    //   z_req = z_meta - 4 (-34)
    //   z_sto = z_meta + 2 (-28)
    //   z_mid = z_meta - 1 (-31)  <-- wire-OR mismatch bus & vertical glass OR-stair
    let z_req = z_meta - 4;
    let z_sto = z_meta + 2;
    let z_mid = z_meta - 1;

    for bit in 0..tag_bits {
        let sto_lbl_pre = |b_idx: usize| format!("cmp_sto{b_idx}");
        let y = 2 * bit as i32;
        let pin = (x_tag_pin - 2, y, z_tag_bus);
        b.lever(pin)?;
        addr_pins.push(pin);
        b.on((x_tag_pin - 1, y, z_tag_bus), &repeater("west"))?;
        let t_lbl = format!("tag{bit}");
        b.dust((x_tag_pin, y, z_tag_bus), &t_lbl)?;

        // Branch 1: south to `z_meta`, then east into `meta.data[bit]` (`(-5, y, z_meta)`):
        b.path(
            &t_lbl,
            &[
                (x_tag_pin, y, z_tag_bus),
                (x_tag_pin, y, z_meta),
                meta_data_pins[bit],
            ],
            false,
            true,
            11,
        )?;

        // Branch 2: east along `z_tag_bus` past `meta`, turn south at `x_cmp - 3`, enter XOR at `(x_cmp - 2, y, z_req)`:
        b.path(
            &t_lbl,
            &[
                (x_tag_pin, y, z_tag_bus),
                (x_cmp - 3, y, z_tag_bus),
                (x_cmp - 3, y, z_req),
                (x_cmp - 2, y, z_req),
            ],
            false,
            true,
            12,
        )?;

        // Route `meta.q0[bit]` (`(x_meta_end, y, z_meta)`) via a single isolating repeater at `x_meta_end + 1`
        // directly into the XOR `sto` bus (`(x_cmp - 1, y, z_sto)` arrives at strength 10 >= 5 before Comp repeaters).
        b.path(
            &sto_lbl_pre(bit),
            &[
                meta_q0[bit],
                (x_meta_end + 2, y, z_meta),
                (x_meta_end + 2, y, z_sto),
                (x_cmp - 2, y, z_sto),
            ],
            true,
            false,
            12,
        )?;

        // Planar two-comparator subtract XOR at `(x_cmp ..= x_cmp + 6, y, z_req ..= z_sto)`:
        //   req_in power 15 at `(x_cmp - 1, y, z_req)`, sto_in power 10 at `(x_cmp - 1, y, z_sto)`
        let req_lbl = format!("cmp_req{bit}");
        let sto_lbl = sto_lbl_pre(bit);
        b.dust((x_cmp - 1, y, z_req), &req_lbl)?;
        b.dust((x_cmp - 1, y, z_sto), &sto_lbl)?;

        // `sto` runs east along `z_sto` to `x_cmp + 4` (Comp2 rear) and branches north at `x_cmp` to `z_req + 2` (Comp1 west side):
        for x in x_cmp..=x_cmp + 4 {
            b.dust((x, y, z_sto), &sto_lbl)?;
        }
        b.on((x_cmp + 4, y, z_sto - 1), &repeater("south"))?;
        for z in (z_req + 2)..z_sto {
            b.dust((x_cmp, y, z), &sto_lbl)?;
        }
        b.on((x_cmp + 1, y, z_req + 2), &repeater("west"))?;

        // `req` runs east along `z_req` to `x_cmp + 6` (Comp2 east side) and taps south at `x_cmp + 2` (Comp1 rear):
        for x in x_cmp..=x_cmp + 6 {
            b.dust((x, y, z_req), &req_lbl)?;
        }
        b.on((x_cmp + 2, y, z_req + 1), &repeater("north"))?;
        for z in (z_req + 1)..=(z_sto - 2) {
            b.dust((x_cmp + 6, y, z), &req_lbl)?;
        }
        b.on((x_cmp + 5, y, z_sto - 2), &repeater("east"))?;

        // Comp1 (`req & !sto`) at `(x_cmp + 2, y, z_req + 2)` facing north -> outputs south into `z_mid`:
        b.on(
            (x_cmp + 2, y, z_req + 2),
            "minecraft:comparator[facing=north,mode=subtract,powered=false]",
        )?;
        // Comp2 (`sto & !req`) at `(x_cmp + 4, y, z_sto - 2)` facing south -> outputs north into `z_mid`:
        b.on(
            (x_cmp + 4, y, z_sto - 2),
            "minecraft:comparator[facing=south,mode=subtract,powered=false]",
        )?;

        // Wire-OR mismatch at `z_mid` + 0-tick vertical glass climb to `y + 2` via `(x_cmp + 3, y + 1, z_mid - 1)`:
        for x in (x_cmp + 2)..=(x_cmp + 4) {
            b.dust((x, y, z_mid), "cmp_mismatch")?;
        }
        b.dust((x_cmp + 3, y + 1, z_mid - 1), "cmp_mismatch")?;
    }

    // 6) Final `hit = stored_valid & !any_mismatch` gate at `y = valid_y` (`2 * tag_bits`):
    //    `stored_valid` comes from `meta.q0[tag_bits]` at `(x_meta_end, valid_y, z_meta)`.
    b.path(
        "sto_valid",
        &[
            meta_q0[tag_bits],
            (x_meta_end + 2, valid_y, z_meta),
            (x_meta_end + 2, valid_y, z_sto),
            (x_cmp + 2, valid_y, z_sto),
        ],
        true,
        true,
        12,
    )?;
    // Top of vertical glass mismatch OR-stair arrives at `(x_cmp + 3, valid_y, z_mid)` -> south to `(x_cmp + 3, valid_y, z_sto - 1)` repeater:
    b.dust((x_cmp + 3, valid_y, z_mid), "cmp_mismatch")?;
    b.dust((x_cmp + 3, valid_y, z_mid + 1), "cmp_mismatch")?;
    b.on((x_cmp + 3, valid_y, z_sto - 1), &repeater("north"))?;
    // Subtract comparator at `(x_cmp + 3, valid_y, z_sto)`: rear = `stored_valid` (west), side = `any_mismatch` (north):
    b.on(
        (x_cmp + 3, valid_y, z_sto),
        "minecraft:comparator[facing=west,mode=subtract,powered=false]",
    )?;
    b.on((x_cmp + 4, valid_y, z_sto), &repeater("west"))?;
    let hit_pin = (x_cmp + 5, valid_y, z_sto);
    b.dust(hit_pin, "hit")?;

    // 7) Expose clean top-level port map matching the structural HDL interface.
    let mut inputs = BTreeMap::new();
    inputs.insert("clk".to_owned(), vec![clk_pin]);
    inputs.insert("addr".to_owned(), addr_pins);
    inputs.insert("wdata".to_owned(), wdata_pins);
    inputs.insert("we".to_owned(), vec![we_pin]);
    inputs.insert("invalidate".to_owned(), vec![inv_pin]);

    let mut outputs = BTreeMap::new();
    outputs.insert("rdata".to_owned(), rdata_pins);
    outputs.insert("hit".to_owned(), vec![hit_pin]);

    b.0.inputs = inputs;
    b.0.outputs = outputs;
    Ok(b.0)
}
