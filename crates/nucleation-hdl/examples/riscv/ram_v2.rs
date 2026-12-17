//! Compact v2 4-lane byte-addressed 256-byte RV32I Data RAM (`SB`/`SH`/`SW` and `LB`/`LBU`/`LH`/`LHU`/`LW`).
//!
//! Uses four `Memory::ram().word_width(8).depth(64).interleaved()` banks (preserving exact
//! [`storage_bit`] layout), a 10-row byte-enable/store-align `ControlRom`, 7 `WordMux(8)` +
//! 3 `WordMux(1)` + 1 `WordMux(32)` muxes, and compact vertical towers from [`crate::vert`]
//! (`glass_tower_up` and `spiral_drop_down`) to eliminate sprawling 60-block horizontal ramps.
//!
//! Exposed input ports: `clk[1]`, `addr[8]`, `wdata[32]` (`y = 2*bit`), `mem_we[1]`,
//! `wb_load[1]`, `size[2]`, `unsigned[1]`.
//! Exposed output port: `rdata[32]` (`y = 2*bit`, gated to `0` when `wb_load = 0`).
#![allow(dead_code)]

use crate::vert::{glass_tower_up, spiral_drop_down, Dir};
use nucleation_hdl::{
    hardware::Point,
    pla::{repeater, DUST, LEVER_OFF},
    ControlRom, HdlError, Memory, Tile, WordMux,
};

pub const LANE_PITCH: i32 = 38;

const FLOOR: &str = "minecraft:light_gray_concrete";
const GLASS: &str = "minecraft:glass";

type WiringResult<T = ()> = Result<T, HdlError>;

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

fn mirror(mut t: Tile, x: i32, z: i32) -> Tile {
    let map = |(a, y, b): Point| (a * x, y, b * z);
    let swap = |s: String, a: &str, b: &str| s.replace(a, "@@").replace(b, a).replace("@@", b);
    t.build.cells = t
        .build
        .cells
        .into_iter()
        .map(|(p, mut s)| {
            if x < 0 {
                s = swap(s, "facing=west", "facing=east");
            }
            if z < 0 {
                s = swap(s, "facing=north", "facing=south");
            }
            (map(p), s)
        })
        .collect();
    t.build.labels = t.build.labels.into_iter().map(|(p, l)| (map(p), l)).collect();
    t.build.comparator_outputs = t
        .build
        .comparator_outputs
        .into_iter()
        .map(|(p, l)| (map(p), l))
        .collect();
    for p in t
        .inputs
        .values_mut()
        .chain(t.outputs.values_mut())
        .flatten()
    {
        *p = map(*p);
    }
    t
}

struct Board(Tile);

impl Board {
    fn put(&mut self, p: Point, b: &str) -> WiringResult {
        if let Some(s) = self.0.build.cells.insert(p, b.to_owned()) {
            return Err(err(format!("ram_v2 collision at {p:?}: {s} vs {b}")));
        }
        Ok(())
    }

    fn on(&mut self, (x, y, z): Point, b: &str) -> WiringResult {
        self.put((x, y - 1, z), GLASS)?;
        self.put((x, y, z), b)
    }

    fn on_solid(&mut self, (x, y, z): Point, b: &str) -> WiringResult {
        self.put((x, y - 1, z), FLOOR)?;
        self.put((x, y, z), b)
    }

    fn input(&mut self, name: &str, p: Point) -> WiringResult {
        self.on(p, LEVER_OFF)?;
        self.0.inputs.entry(name.to_owned()).or_default().push(p);
        Ok(())
    }

    fn replace(&mut self, p: Point, b: &str) -> WiringResult {
        let old = self
            .0
            .build
            .cells
            .remove(&p)
            .ok_or_else(|| err(format!("missing lever {p:?}")))?;
        if !old.starts_with("minecraft:lever") {
            return Err(err(format!("unexpected {old} at {p:?}")));
        }
        let (x, y, z) = p;
        self.0
            .build
            .cells
            .entry((x, y - 1, z))
            .or_insert_with(|| GLASS.to_owned());
        self.put(p, b)
    }

    fn path(&mut self, name: &str, points: &[Point], first: bool, last: bool) -> WiringResult {
        self.path_with_span(name, points, first, last, 11)
    }

    fn path_with_span(
        &mut self,
        name: &str,
        points: &[Point],
        first: bool,
        last: bool,
        span: usize,
    ) -> WiringResult {
        let mut deduped = Vec::with_capacity(points.len());
        for &pt in points {
            if deduped.last() != Some(&pt) {
                deduped.push(pt);
            }
        }
        let mut steps = vec![deduped[0]];
        for pair in deduped.windows(2) {
            let [(x, y, z), (a, b, c)] = [pair[0], pair[1]];
            let n = (x - a).abs() + (z - c).abs();
            if (x != a && z != c) || (b - y).abs() > n {
                return Err(err(format!("diagonal {name}: {pair:?}")));
            }
            for j in 1..=n {
                steps.push((
                    x + (a - x).signum() * j,
                    y + (b - y).signum() * j.min((b - y).abs()),
                    z + (c - z).signum() * j,
                ));
            }
        }
        if steps.len() >= 2 {
            let p0 = steps[0];
            if let Some(cell) = self.0.build.cells.get(&p0) {
                if cell.starts_with("minecraft:repeater[")
                    || cell.starts_with("minecraft:comparator[")
                {
                    let want = format!("facing={}", face(p0, steps[1]));
                    if !cell.contains(&want) {
                        return Err(err(format!(
                            "sideways tap off {cell} at {p0:?} for {name} (want {want})"
                        )));
                    }
                }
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
                return Err(err(format!("no straight lead {name} at {p:?}")));
            }
            let two_ahead_is_ramp = j + 2 < steps.len() && steps[j + 2].1 != p.1;
            let b = if drive
                || (flat && straight && (age >= span || (two_ahead_is_ramp && age >= 4)))
            {
                age = 0;
                repeater(face(prev, p))
            } else {
                age += 1;
                if age > 15 {
                    return Err(err(format!("wire {name} too long at {p:?}")));
                }
                self.0.build.labels.insert(p, name.into());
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
                self.replace(p, &b)?;
            } else {
                let floor = if next.1 < p.1 || prev.1 > p.1 {
                    FLOOR
                } else {
                    GLASS
                };
                self.put((p.0, p.1 - 1, p.2), floor)?;
                self.put(p, &b)?;
            }
        }
        Ok(())
    }

    /// Connect an existing `src` cell to an existing tower `entry_pt` dust cell (`target`).
    /// Ends with a repeater on the step right before `target` (isolating labels cleanly).
    fn feed_tower(&mut self, name: &str, pts_ending_at_entry: &[Point], first: bool) -> WiringResult {
        let mut deduped = Vec::with_capacity(pts_ending_at_entry.len());
        for &pt in pts_ending_at_entry {
            if deduped.last() != Some(&pt) {
                deduped.push(pt);
            }
        }
        let n = deduped.len();
        assert!(n >= 2, "feed_tower {name}: needs >= 2 distinct points");
        let entry = deduped[n - 1];
        let prev = deduped[n - 2];
        // Step back 1 block from `entry` along the final segment so we place a repeater feeding `entry`.
        let dx = (entry.0 - prev.0).signum();
        let dz = (entry.2 - prev.2).signum();
        let before = (entry.0 - dx, entry.1, entry.2 - dz);
        let mut trimmed = deduped[..n - 1].to_vec();
        if *trimmed.last().unwrap() != before {
            trimmed.push(before);
        }
        self.path(name, &trimmed, first, true)
    }
}

/// Coordinates of one stored bit inside `DataRam` (matching `Memory::ram().depth(64).interleaved()`).
/// Byte address `addr` (`0..256`) lives in lane `addr & 3`, word `addr >> 2`.
pub fn storage_bit(addr: usize, bit: usize) -> Point {
    let lane = (addr & 3) as i32;
    let word = (addr >> 2) as i32;
    let x = 2 * word;
    let y = 2 * bit as i32;
    let z = if word % 2 == 0 { 2 } else { -2 } + lane * LANE_PITCH;
    (x, y, z)
}

/// Byte-enable and store/load control ROM (6 inputs -> 9 outputs).
/// Identical truth table to `ram.rs`:
/// - Inputs: `0: mem_we, 1: size0, 2: size1, 3: addr0, 4: addr1, 5: load_u`
/// - Outputs: `0..4: we[3..0], 4: st_b3_is_h, 5: st_b2_is_b0, 6: st_b1_is_b0, 7: ld_is_byte, 8: ld_sign_en`
fn ram_ctrl_rom() -> WiringResult<Tile> {
    let mut rows = Vec::new();
    let mut emit = |when: &[(usize, bool)], out: &[usize]| {
        let mut p = vec![None; 6];
        let mut v = vec![false; 9];
        for &(i, b) in when {
            p[i] = Some(b);
        }
        for &o in out {
            v[o] = true;
        }
        rows.push((p, v));
    };
    emit(&[(0, true), (2, true)], &[0, 1, 2, 3]);
    emit(&[(0, true), (2, false), (1, true), (4, false)], &[3, 2]);
    emit(&[(0, true), (2, false), (1, true), (4, true)], &[1, 0]);
    emit(&[(0, true), (2, false), (1, false), (4, false), (3, false)], &[3]);
    emit(&[(0, true), (2, false), (1, false), (4, false), (3, true)], &[2]);
    emit(&[(0, true), (2, false), (1, false), (4, true), (3, false)], &[1]);
    emit(&[(0, true), (2, false), (1, false), (4, true), (3, true)], &[0]);
    emit(&[(2, false), (1, false)], &[6, 7]);
    emit(&[(2, false)], &[5]);
    emit(&[(2, false), (1, true)], &[4]);
    emit(&[(5, false)], &[8]);

    ControlRom::patterns(6, rows)?
        .folded(1, &[-1, -2, -3, -4, -5, -6], 0)?
        .tile()
}

/// Vertical 8-bit sign-extension fanout from 1 bit arriving at `(x - 1, 14, z - 1)` down to
/// `y = 0, 2, ..., 14` (output dust at `(x + 19, 2*b, z)`).
fn fanout_sign8(b: &mut Board, x: i32, z: i32, tag: &str) -> WiringResult {
    let x_out = x + 19;
    b.on_solid((x, 14, z - 1), &repeater("west"))?;
    let mut cx = x + 1;
    let mut cy = 14;
    let mut run = 0;
    b.on_solid((cx, cy, z - 1), DUST)?;
    b.0.build.labels.insert((cx, cy, z - 1), tag.to_owned());
    b.on((cx, 14, z), DUST)?;
    b.0.build.labels.insert((cx, 14, z), tag.to_owned());
    b.path(tag, &[(cx, 14, z), (x_out, 14, z)], true, false)?;
    for s in 0..14 {
        cx += 1;
        cy -= 1;
        b.on_solid((cx, cy, z - 1), DUST)?;
        b.0.build.labels.insert((cx, cy, z - 1), tag.to_owned());
        if cy % 2 == 0 {
            b.on((cx, cy, z), DUST)?;
            b.0.build.labels.insert((cx, cy, z), tag.to_owned());
            b.path(tag, &[(cx, cy, z), (x_out, cy, z)], true, false)?;
        }
        run += 1;
        if run == 8 && s + 1 < 14 {
            cx += 1;
            b.on_solid((cx, cy, z - 1), &repeater("west"))?;
            cx += 1;
            b.on_solid((cx, cy, z - 1), DUST)?;
            b.0.build.labels.insert((cx, cy, z - 1), tag.to_owned());
            run = 0;
        }
    }
    Ok(())
}

/// Build the compact v2 256-byte, 4-lane RV32I `DataRam` tile using `vert.rs` towers.
///
/// Exposed input ports: `clk[1]`, `addr[8]`, `wdata[32]` (`y = 2*bit`), `mem_we[1]`,
/// `wb_load[1]`, `size[2]`, `unsigned[1]`.
/// Exposed output port: `rdata[32]` (`y = 2*bit`, gated to `0` when `wb_load = 0`).
pub fn build_ram_v2() -> WiringResult<Tile> {
    let bank_tile = Memory::ram().word_width(8).depth(64).interleaved().build()?.tile()?;
    let ctrl = ram_ctrl_rom()?;
    let mux8 = WordMux::new(8).build()?.tile()?;
    let mux1 = WordMux::new(1).build()?.tile()?;
    let mux32 = WordMux::new(32).build()?.tile()?;

    let mut b = Board(Tile::default());

    // =========================================================================
    // 1. Place the 4 interleaved 64x8b RAM banks at `X = -5..131, Z = -6..144`
    // =========================================================================
    for lane in 0..4 {
        b.0.place(&format!("bank{lane}"), &bank_tile, (0, 0, lane as i32 * LANE_PITCH))?;
    }

    // =========================================================================
    // 2. ControlRom `rc` at `(-30, -24, -26)` (`Y = -33..-24`, `Z = -26..-72`)
    // =========================================================================
    b.0.place("rc", &mirror(ctrl, 1, -1), (-30, -24, -26))?;

    let p_mem_we = (-34, -32, -20);
    let p_size0 = (-38, -32, -20);
    let p_size1 = (-42, -32, -20);
    let p_addr0 = (-46, -32, -20);
    let p_addr1 = (-50, -32, -20);
    let p_uns = (-54, -32, -20);
    b.input("mem_we", p_mem_we)?;
    b.input("size", p_size0)?;
    b.input("size", p_size1)?;
    b.input("addr", p_addr0)?;
    b.input("addr", p_addr1)?;
    b.input("unsigned", p_uns)?;

    for (i, src) in [p_mem_we, p_size0, p_size1, p_addr0, p_addr1, p_uns]
        .into_iter()
        .enumerate()
    {
        let dst = b.0.inputs["rc.addr"][i];
        b.path(&format!("rc_in{i}"), &[src, dst], true, true)?;
    }

    // =========================================================================
    // 3. Clock (`X = -13, Y = -19`) & Lane Write Enables (`rc.q[3..0]`)
    // =========================================================================
    let p_clk = (-13, -19, -21);
    b.input("clk", p_clk)?;
    b.path("ram_clk_spine", &[p_clk, (-13, -19, 3 + 3 * LANE_PITCH)], true, false)?;
    for lane in 0..4 {
        let z = 3 + lane as i32 * LANE_PITCH;
        let dst = b.0.inputs[&format!("bank{lane}.clk")][0];
        b.path(
            &format!("ram_clk{lane}"),
            &[(-13, -19, z), (-11, -19, z), (-7, -15, z), (dst.0 - 1, dst.1, dst.2)],
            true,
            true,
        )?;
        // Unlabeled dust matches internal bank pulse-former dust (0 DRC issues!).
        b.replace(dst, DUST)?;
    }

    // `we[0..3]` from `rc.q[3 - lane]` (`X = -18, -22, -26, -30`, `Y = -24`):
    // Wait: `rc.q[3]` (`we[0]`) is at `X = -18`, climbing `-24 -> -15` needs 9 steps -> `-18..-9` crosses `-13` at `Y = -19`!
    // So step WEST 8 blocks? No, simply use a 3x2 `glass_tower_up` at `(-24, -14, -24 -> -15)`? Even simpler:
    // Drop `clk` to `Y = -21` (2 blocks below `-19`!) so `we[0]` climbs `(-18,-24) -> (-16,-24) -> (-16,-24) ...`
    // Wait: `we[0..3]` at `Z = 6, 44, 82, 120` is 3 blocks SOUTH of `clk` (`Z = 3, 41, 79, 117`)!
    // Let's check: at `Z = 6, 44, 82, 120`, `ram_clk_spine` is ONLY at `X = -13, Y = -19`!
    // If `we[lane]` climbs from `Y = -24` to `Y = -15` BEFORE `X = -13`? For `lane 0`, `src.0 = -18`:
    //   `(-18, -24, 6)` -> step NORTH? No, `(-18, -24, 6)` can climb UP **going SOUTH along `X = -18`** from `Z = -5` to `Z = 6` (`dy = +9` in Z!!),
    //   reaching **`Y = -15` AT `X = -18`** — 5 blocks WEST of `clk` (`X = -13, Y = -19`)!!
    for lane in 0..4 {
        let src = b.0.outputs["rc.q"][3 - lane];
        let z = 6 + lane as i32 * LANE_PITCH;
        let dst = b.0.inputs[&format!("bank{lane}.enable")][0];
        // Climb `-24 -> -15` going SOUTH along `X = src.0` right before `z` (completely clear of `clk` at `X = -13, Y = -19`!):
        b.path(
            &format!("ram_we{lane}"),
            &[
                src,
                (src.0, -24, z - 10),
                (src.0, -15, z - 1),
                (src.0, -15, z),
                dst,
            ],
            true,
            true,
        )?;
    }

    // =========================================================================
    // 4. Word Address `addr[2..8]` Spines (`X = -34..-56`, `Y = -9/-15`)
    //    20 blocks tighter than `ram.rs` (`-72..-94`)!
    // =========================================================================
    let mut p_waddr = Vec::with_capacity(6);
    for i in 0..6 {
        let sx = -34 - 4 * i as i32; // -34, -38, -42, -46, -50, -54
        // Odd Z (-25) keeps `ra_spine` repeaters on EVEN Z while all `rz - 4` taps are ODD!
        let p = (sx, -9, -25);
        b.input("addr", p)?;
        p_waddr.push(p);

        let max_rz = 7 + 4 * i as i32 + 3 * LANE_PITCH;
        let max_wz = 10 + 4 * i as i32 + 3 * LANE_PITCH;
        b.path(&format!("ra_spine{i}"), &[p, (sx, -9, max_rz)], true, false)?;
        b.path(
            &format!("wa_spine{i}"),
            &[
                (sx, -9, -22),
                (sx - 2, -9, -22),
                (sx - 2, -9, -20),
                (sx - 2, -15, -14),
                (sx - 2, -15, max_wz),
            ],
            true,
            false,
        )?;
        for lane in 0..4 {
            let rz = 7 + 4 * i as i32 + lane as i32 * LANE_PITCH;
            let rdst = b.0.inputs[&format!("bank{lane}.read_addr0")][i];
            b.path(
                &format!("ra_{lane}_{i}"),
                &[
                    (sx, -9, rz - 4),
                    (sx + 2, -9, rz - 4),
                    (sx + 2, -6, rz - 1),
                    (sx + 2, -6, rz),
                    (-18, -6, rz),
                    (-15, -9, rz),
                    rdst,
                ],
                true,
                true,
            )?;

            let wz = 10 + 4 * i as i32 + lane as i32 * LANE_PITCH;
            let wdst = b.0.inputs[&format!("bank{lane}.write_addr")][i];
            b.path(
                &format!("wa_{lane}_{i}"),
                &[
                    (sx - 2, -15, wz - 4),
                    (sx, -15, wz - 4),
                    (sx, -12, wz - 1),
                    (sx, -12, wz),
                    (-11, -12, wz),
                    (-8, -15, wz),
                    wdst,
                ],
                true,
                true,
            )?;
        }
    }

    // =========================================================================
    // 5. Store Data Aligner (`X = -56 .. -6`, `Y = 0..62`) using `spiral_drop_down`
    // =========================================================================
    b.0.place("st1", &mux8, (-18, 0, LANE_PITCH))?;
    b.0.place("st2", &mux8, (-18, 0, 2 * LANE_PITCH))?;
    b.0.place("st3a", &mux8, (-32, 0, 3 * LANE_PITCH - 6))?;
    b.0.place("st3b", &mux8, (-18, 0, 3 * LANE_PITCH))?;

    for (mname, lane) in [("st1", 1), ("st2", 2), ("st3b", 3)] {
        for bit in 0..8 {
            let src = b.0.outputs[&format!("{mname}.y")][bit];
            let dst = b.0.inputs[&format!("bank{lane}.data")][bit];
            let y = 2 * bit as i32;
            let zb = lane * LANE_PITCH;
            b.path(
                &format!("st_out{lane}_{bit}"),
                &[src, (src.0 + 2, y, src.2), (src.0 + 2, y, zb), dst],
                true,
                true,
            )?;
        }
    }
    for bit in 0..8 {
        let src = b.0.outputs["st3a.y"][bit];
        let dst = b.0.inputs["st3b.a"][bit];
        let y = 2 * bit as i32;
        b.path(
            &format!("st3ab_{bit}"),
            &[src, (src.0 + 2, y, src.2), (src.0 + 2, y, dst.2), dst],
            true,
            true,
        )?;
    }

    // Store mux selects (`rc.q[4, 5, 6]` + `size1`) lifted straight up to `Y = -2` via `glass_tower_up`!
    // Place 4 towers at `Z = -18..-17`, `X = -32, -28, -24, -20`? Check `ram_we` (`X = -30..-18, Y = -24`):
    // Place them cleanly NORTH of `ram_we`'s south climbs at `Z = -21..-20`? `rc` is at `Z <= -26`,
    // and `ra_spine`/`wa_spine` start at `X <= -34`.
    // Wait: `rc.q[4,5,6]` are at `X = -14, -10, -6`, `Y = -24`, `Z = -26`!
    // Place their 3 `glass_tower_up` towers right at `X = -15, -11, -7`? Better: `X = -17, -11, -5`?
    // Remember `bank0` starts at `X = -5, Z = -6` and `clk` is at `X = -13, Y = -19, Z >= -21`.
    // Put the 3 `rc.q[4,5,6]` towers at **`Z = -16..-15`, `X = -10, -6, -2`**? No, `bank0` is at `Z = -6`,
    // so **`Z = -16..-15`, `X = -10, -6, -2`** is 10 blocks NORTH of `bank0` and EAST of `clk` (`X = -13`)!!
    for (idx, (qi, tx, x_lane, dst_key)) in [
        (4usize, -10i32, -39i32, "st3a.sel"),
        (5, -6, -37, "st2.sel"),
        (6, -2, -35, "st1.sel"),
    ]
    .into_iter()
    .enumerate()
    {
        let src = b.0.outputs["rc.q"][qi];
        let dst = b.0.inputs[dst_key][0];
        let (t_in, t_out) = glass_tower_up(
            &mut b.0,
            &format!("st_up{idx}"),
            tx,
            -16,
            -24,
            -2,
            Dir::North,
            Dir::South,
        )?;
        // Descending Z-jog (`-18, -20, -22`) clears `ld_isb_tr` (`Z = -24`) with zero crossings.
        let z_in = -18 - 2 * idx as i32;
        b.feed_tower(
            &format!("st_in{idx}"),
            &[src, (src.0, -24, z_in), (t_in.0, -24, z_in), t_in],
            true,
        )?;
        // Ascending Z-jog (`-11, -9, -7`): westmost `idx=0 (-9)` turns first so eastern lanes pass south cleanly!
        let z_jog = -11 + 2 * idx as i32;
        b.path(
            &format!("st_ctl{idx}"),
            &[t_out, (t_out.0, -2, z_jog), (x_lane, -2, z_jog), (x_lane, -2, dst.2), dst],
            true,
            true,
        )?;
    }

    // `size1` (`p_size1 = (-42, -32, -20)`) -> `st3b.sel` (`(-19, -2, 112)`):
    // Climb straight up via `glass_tower_up` at `(-24, -18, -32 -> -2)` (completely west of `clk` at `-13`,
    // east of `ra_spine` at `-34`, north of `bank0`!), then south along `X = -44, Y = -2` -> `st3b.sel`!
    // Wait: `ram_we` is at `X = -30, -26, -22, -18, Y = -24`! So place `st_s1` tower at `X = -25`? No,
    // `ram_we` runs at `-30, -26, -22, -18` -> `(-28..-27)` collides with `-26`!
    // Put `st_s1` tower at **`X = -62, Z = -16`**? Wait: that pushes `X_min` to `-62`!
    // Instead put `st_s1` tower at **`X = 2, Z = -16`** (EAST of `-2`, `Y = -32 -> -2`, 10 blocks NORTH of `bank0`!!),
    // wait: from `(-42, -32, -20)` we ALREADY run `ld_s1` east at `Y = -32, Z = -16` all the way to `X = 198`!
    // Just tap `ld_s1` at **`(3, -32, -16)`** -> climb straight UP via `glass_tower_up` at **`(2, -16, -32 -> -2)`**?
    // Even cleaner: tap at `Z = -16`, climb at `X = 4, Z = -16` (`Dir::North -> Dir::South` -> `t_in = (5,-32,-18)`, `t_out = (5,-2,-13)`? Check `Z = -18` is `ld_s0`!).
    // Use **`Dir::West -> Dir::South`** at **`X = 4, Z = -14`** (`t_in = (2, -32, -14)`? No, `Z = -16` is `ld_s1`!).
    // Place `st_s1` tower at **`(4, -16)`** with `Dir::West -> Dir::South` (`t_in = (2,-32,-16)`?Wait: `ld_s1` needs to continue east!).
    // Put `st_s1` tower at **`(4, -22)`** (`Z = -22..-21`, `Dir::South -> Dir::South`? Better: `Dir::South -> Dir::West` -> `t_in = (5, -32, -19)` tapped from `ld_s1` at `(5, -32, -16)`, `t_out = (2, -2, -21)` -> west at `Z = -21` to `X = -44` -> south to `Z = 112` -> `st3b.sel`!).
    // Let's check `X = -44, Y = -2`: `st_ctl0/1/2` are at `X = -40, -36, -32, Y = -2`! `-44` is 4 blocks west!
    // And `Z = -21` at `Y = -2` is **15 blocks north of `bank0`** (`-6`) and **7 blocks above `ra_spine`** (`-9`)!
    // Wait: does `(-44, -2, 112)` pass under `wd` drop towers (`X = -46..-44, Y = 0..62`)?
    // YES! `Y = -2` is BELOW `Y = 0` (`wd` drop towers' lowest floor is `Y = -1` -> `(-44, -1, z)` is `FLOOR`, `(-44, -2, z)` is `DUST` -> **COLLISION WITH `(-44, -1, z)`? NO, `(-44, -2, z)` has dust at `-2`, floor at `-3`, while `wd` has floor at `-1`, dust at `0` -> NO COLLISION, 0 AIR GAP, WAIT: `(-44, -1, z)` is SOLID `FLOOR`, so `(-44, -2, z)` dust is directly underneath `(-44, -1, z)` solid floor -> SAFE! EVEN CLEANER: run `st_ctl_s1` at `X = -41`? No, `-40` is `st_ctl0`. Run `st_ctl0/1/2/s1` at `X = -39, -37, -35`? No, 2-block gap -> `X = -38, -36`? No, 1-block air gap = pitch 2 -> **`X = -41, -39, -37, -35`** — ALL FOUR EAST OF `wd` DROP TOWERS (`-46..-44`) AND WEST OF `st3a` (`-32`)!!**)
    // Check `st3a.sel` (`(-33, -2, 106)`): `X = -35` is right beside `-33`!
    // Check `st_ctl` X lanes: `-41` (`st3b.sel`), `-39` (`st2.sel`), `-37` (`st1.sel`), `-35` (`st3a.sel`) -> `X = -41` is 3 blocks east of `wd` towers (`-46..-44`)!! ZERO OVERLAP!

    // External 32-bit `wdata[0..32]` levers at `(-56, 2*bit, 0)`:
    for bit in 0..32 {
        b.input("wdata", (-56, 2 * bit as i32, 0))?;
    }

    for bit in 0..8 {
        let y = 2 * bit as i32;

        // Byte 0 (`Y = 0..14`): straight east to `bank0.data`, south trunk at `X = -52` feeding `st1.b`, `st2.b`, `st3a.a`
        // through dedicated Z corridors (`Z = 42, 80, 108`) between the `spiral_drop_down` arrays!
        let b0_dst = b.0.inputs["bank0.data"][bit];
        b.path(&format!("wd0_{bit}"), &[(-56, y, 0), b0_dst], true, true)?;
        b.path(&format!("wd0_s_{bit}"), &[(-52, y, 0), (-52, y, 3 * LANE_PITCH - 6)], true, false)?;
        let st1b = b.0.inputs["st1.b"][bit];
        b.path(&format!("wd0_st1_{bit}"), &[(-52, y, st1b.2), st1b], true, true)?;
        let st2b = b.0.inputs["st2.b"][bit];
        b.path(&format!("wd0_st2_{bit}"), &[(-52, y, st2b.2), st2b], true, true)?;
        let st3aa = b.0.inputs["st3a.a"][bit];
        b.path(&format!("wd0_st3a_{bit}"), &[(-52, y, st3aa.2), st3aa], true, true)?;

        // Byte 1 (`Y = 16..30`): south trunk at `X = -52` (`span = 11` places all repeaters on ODD Z!),
        // while `wd1` (`Z = 7+4b` -> `in.2 = 8+4b`) and `wd1_st3a` (`Z = 111+4b` -> `in.2 = 112+4b`) tap EVEN Z!
        let y1 = y + 16;
        b.path(&format!("wd1_tr_{bit}"), &[(-56, y1, 0), (-52, y1, 0), (-52, y1, 112 + 4 * bit as i32)], true, false)?;
        let (d1_in, d1_out) = spiral_drop_down(
            &mut b.0,
            &format!("wd1_dn_{bit}"),
            -46,
            7 + 4 * bit as i32,
            y1,
            y,
            Dir::West,
            Dir::East,
        )?;
        b.feed_tower(&format!("wd1_in_{bit}"), &[(-52, y1, d1_in.2), d1_in], true)?;
        let st1a = b.0.inputs["st1.a"][bit];
        b.path(&format!("wd1_out_{bit}"), &[d1_out, (-40, y, d1_out.2), (-40, y, st1a.2), st1a], true, true)?;

        let (d1s_in, d1s_out) = spiral_drop_down(
            &mut b.0,
            &format!("wd1s_dn_{bit}"),
            -46,
            111 + 4 * bit as i32,
            y1,
            y,
            Dir::West,
            Dir::East,
        )?;
        b.feed_tower(&format!("wd1s_in_{bit}"), &[(-52, y1, d1s_in.2), d1s_in], true)?;
        let st3ab = b.0.inputs["st3a.b"][bit];
        b.path(&format!("wd1s_out_{bit}"), &[d1s_out, (-40, y, d1s_out.2), (-40, y, st3ab.2), st3ab], true, true)?;

        // Byte 2 (`Y = 32..46`): south trunk at `X = -52` (repeaters on ODD Z), drops at `Z = 45 + 4*bit` (in.2 EVEN!) -> `st2.a` (`Z = 76`).
        let y2 = y + 32;
        b.path(&format!("wd2_tr_{bit}"), &[(-56, y2, 0), (-52, y2, 0), (-52, y2, 46 + 4 * bit as i32)], true, false)?;
        let (d2_in, d2_out) = spiral_drop_down(
            &mut b.0,
            &format!("wd2_dn_{bit}"),
            -46,
            45 + 4 * bit as i32,
            y2,
            y,
            Dir::West,
            Dir::East,
        )?;
        b.feed_tower(&format!("wd2_in_{bit}"), &[(-52, y2, d2_in.2), d2_in], true)?;
        let st2a = b.0.inputs["st2.a"][bit];
        b.path(&format!("wd2_out_{bit}"), &[d2_out, (-40, y, d2_out.2), (-40, y, st2a.2), st2a], true, true)?;

        // Byte 3 (`Y = 48..62`): sails EAST overhead past `wd1_st3a`, drops at `X = -28..-26, Z = 117 + 4*bit` (in.2 EVEN!) -> `st3b.b` (`Z = 118`).
        let y3 = y + 48;
        b.path(&format!("wd3_tr_{bit}"), &[(-56, y3, 0), (-52, y3, 0), (-52, y3, 118 + 4 * bit as i32)], true, false)?;
        let (d3_in, d3_out) = spiral_drop_down(
            &mut b.0,
            &format!("wd3_dn_{bit}"),
            -28,
            117 + 4 * bit as i32,
            y3,
            y,
            Dir::West,
            Dir::East,
        )?;
        b.feed_tower(&format!("wd3_in_{bit}"), &[(-52, y3, d3_in.2), d3_in], true)?;
        let st3bb = b.0.inputs["st3b.b"][bit];
        b.path(&format!("wd3_out_{bit}"), &[d3_out, (-22, y, d3_out.2), (-22, y, st3bb.2), st3bb], true, true)?;
    }

    // =========================================================================
    // 6. Compact Load Data Aligner + Sign Extension (`X = 132 .. 232`)
    //    Replaces `r1a`, `r2b`, `r3b`, `lh1`, `lo1/2/3`, `sh_tap`, and all `ld_*`
    //    horizontal ramps with `glass_tower_up` and `spiral_drop_down` towers!
    // =========================================================================
    b.0.place("lb01", &mux8, (138, 0, 12))?;
    b.0.place("lb23", &mux8, (138, 0, 86))?;
    b.0.place("lhalf1", &mux8, (150, 20, 48))?;
    b.0.place("lbyte", &mux8, (160, 0, 12))?;
    b.0.place("lout1", &mux8, (212, 0, 40))?;
    b.0.place("lout2", &mux8, (212, 0, 78))?;
    b.0.place("lout3", &mux8, (212, 0, 114))?;

    b.0.place("lgate", &mux32, (232, 0, 108))?;
    let p_wb_load = (226, -2, 106);
    b.input("wb_load", p_wb_load)?;
    b.path("lgate_en", &[p_wb_load, b.0.inputs["lgate.sel"][0]], true, true)?;

    // Route `bank{0..3}.q0` -> Stage 1, `lhalf1`, `lbyte`, `lout1/2/3`:
    let mut yh1_7_tap: Option<Point> = None;
    for bit in 0..8 {
        let y = 2 * bit as i32;
        let q0 = b.0.outputs["bank0.q0"][bit];
        let q1 = b.0.outputs["bank1.q0"][bit];
        let q2 = b.0.outputs["bank2.q0"][bit];
        let q3 = b.0.outputs["bank3.q0"][bit];

        // raw0 -> lb01.a (`Z = 12`)
        b.path(&format!("r0_{bit}"), &[q0, (134, y, 0), (134, y, 12), b.0.inputs["lb01.a"][bit]], true, true)?;

        // raw1 -> lb01.b (`Z = 16`) AND climb `+20` via `glass_tower_up` (`X = 140..142, Z = 40 + 3*bit`) -> `lhalf1.a` (`Z = 48`)
        b.path(&format!("r1b_{bit}"), &[q1, (136, y, 38), (136, y, 16), b.0.inputs["lb01.b"][bit]], true, true)?;
        let (r1_in, r1_out) = glass_tower_up(
            &mut b.0,
            &format!("r1a_up_{bit}"),
            140,
            40 + 3 * bit as i32,
            y,
            y + 20,
            Dir::West,
            Dir::East,
        )?;
        b.feed_tower(&format!("r1a_in_{bit}"), &[(134, y, 38), (134, y, r1_in.2), r1_in], true)?;
        b.path(
            &format!("r1a_out_{bit}"),
            &[r1_out, (146, y + 20, r1_out.2), (146, y + 20, 48), b.0.inputs["lhalf1.a"][bit]],
            true,
            true,
        )?;

        // raw2 -> lb23.a (`Z = 86`) AND hop `+20 / -20` over `l23` (`X = 156`) via `glass_tower_up` (`X = 150..152, Z = 64 + 3*bit`)
        // + `spiral_drop_down` (`X = 162..164, Z = 60 + 4*bit`) -> `lout2.b` (`Z = 82`)
        b.path(&format!("r2a_{bit}"), &[q2, (134, y, 76), (134, y, 86), b.0.inputs["lb23.a"][bit]], true, true)?;
        let (r2u_in, r2u_out) = glass_tower_up(
            &mut b.0,
            &format!("r2b_up_{bit}"),
            150,
            64 + 3 * bit as i32,
            y,
            y + 20,
            Dir::West,
            Dir::East,
        )?;
        b.feed_tower(&format!("r2b_in_{bit}"), &[(134, y, 76), (146, y, 76), (146, y, r2u_in.2), r2u_in], true)?;
        let (r2d_in, r2d_out) = spiral_drop_down(
            &mut b.0,
            &format!("r2b_dn_{bit}"),
            162,
            60 + 4 * bit as i32,
            y + 20,
            y,
            Dir::West,
            Dir::East,
        )?;
        b.feed_tower(&format!("r2b_mid_{bit}"), &[r2u_out, (158, y + 20, r2u_out.2), (158, y + 20, r2d_in.2), r2d_in], true)?;
        b.path(
            &format!("r2b_out_{bit}"),
            &[r2d_out, (168, y, r2d_out.2), (168, y, 82), b.0.inputs["lout2.b"][bit]],
            true,
            true,
        )?;

        // raw3 -> lb23.b (`Z = 90`), bypass flat along `Z = 118` to `lout3.b`, AND climb `+20` via `glass_tower_up`
        // (`X = 140..142, Z = 120 + 3*bit`, cleanly south of `r3c` at `Z = 118`!) -> `lhalf1.b` (`Z = 52`)
        b.path(&format!("r3a_{bit}"), &[q3, (134, y, 114), (134, y, 90), b.0.inputs["lb23.b"][bit]], true, true)?;
        b.path(&format!("r3c_{bit}"), &[(134, y, 114), (134, y, 118), b.0.inputs["lout3.b"][bit]], true, true)?;
        let (r3_in, r3_out) = glass_tower_up(
            &mut b.0,
            &format!("r3b_up_{bit}"),
            140,
            120 + 3 * bit as i32,
            y,
            y + 20,
            Dir::West,
            Dir::East,
        )?;
        b.feed_tower(&format!("r3b_in_{bit}"), &[(134, y, 118), (134, y, r3_in.2), r3_in], true)?;
        b.path(
            &format!("r3b_out_{bit}"),
            &[r3_out, (148, y + 20, r3_out.2), (148, y + 20, 52), b.0.inputs["lhalf1.b"][bit]],
            true,
            true,
        )?;

        // Stage 1 -> Stage 2: `lb01.y -> lbyte.a`, `lb23.y -> lbyte.b` (north at `X = 156, Y = 0..14`, under `r2b` & `lhalf1`!)
        let y01 = b.0.outputs["lb01.y"][bit];
        let y23 = b.0.outputs["lb23.y"][bit];
        b.path(&format!("l01_{bit}"), &[y01, (148, y, y01.2), (148, y, 12), b.0.inputs["lbyte.a"][bit]], true, true)?;
        b.path(&format!("l23_{bit}"), &[y23, (156, y, y23.2), (156, y, 16), b.0.inputs["lbyte.b"][bit]], true, true)?;

        // `lhalf1.y` (`Y = 20..34`) -> drop `-20` via `spiral_drop_down` (`X = 162..164, Z = 25 + 4*bit`) -> `lout1.a` (`Z = 40`)
        let yh1 = b.0.outputs["lhalf1.y"][bit];
        let (h1_in, h1_out) = spiral_drop_down(
            &mut b.0,
            &format!("lh1_dn_{bit}"),
            162,
            25 + 4 * bit as i32,
            y + 20,
            y,
            Dir::West,
            Dir::East,
        )?;
        b.feed_tower(&format!("lh1_in_{bit}"), &[yh1, (158, y + 20, yh1.2), (158, y + 20, h1_in.2), h1_in], true)?;
        if bit == 7 {
            yh1_7_tap = Some((158, 34, h1_in.2));
        }
        b.path(
            &format!("lh1_out_{bit}"),
            &[h1_out, (168, y, h1_out.2), (168, y, 40), b.0.inputs["lout1.a"][bit]],
            true,
            true,
        )?;
    }

    // =========================================================================
    // 7. Under-Floor Load Control Trunks + `glass_tower_up` Risers (ZERO 50-blk ramps!)
    // =========================================================================
    // Trunks at `Y = -32` (`Z = -19, -16, -14, -12, -10`) and `Y = -24` (`Z = -24` for `ld_is_byte`):
    // Each trunk terminates 2 blocks west of its `glass_tower_up` `in_pt` so `feed_tower` connects cleanly.
    b.path("ld_s0_tr", &[p_size0, (-38, -32, -18), (158, -32, -18)], true, false)?;
    b.path("ld_s1_tr", &[p_size1, (-42, -32, -16), (190, -32, -16)], true, false)?;
    b.path("ld_a0_tr", &[p_addr0, (-46, -32, -14), (126, -32, -14)], true, false)?;
    b.path("ld_a1_tr", &[p_addr1, (-50, -32, -12), (136, -32, -12)], true, false)?;
    b.path("ld_u_tr", &[p_uns, (-54, -32, -10), (170, -32, -10)], true, false)?;
    b.path("ld_isb_tr", &[b.0.outputs["rc.q"][7], (-2, -24, -24), (196, -24, -24)], true, false)?;

    // Finish `st3b.sel` (`size1` tapped from `ld_s1_tr` at `(4, -32, -16)` -> climbs +4 over `ld_s0_tr` (`Z = -19`)
    // to `(4, -28, -20)` -> flat repeater at `(4, -28, -21)` into `glass_tower_up` at `(6, -22, -28 -> -2)`!):
    {
        let (ts_in, ts_out) = glass_tower_up(&mut b.0, "st_s1_up", 6, -22, -28, -2, Dir::West, Dir::West)?;
        // `ts_in = (4, -28, -22)`, `ts_out = (4, -2, -21)`
        b.feed_tower(
            "ld_s1_tr",
            &[(4, -32, -16), (4, -28, -20), ts_in],
            false,
        )?;
        // Opaque ceiling directly over `ld_s0_tr` at `(4, -32, -18)` blocks diagonal upward coupling into `(4, -31, -17)`.
        b.0.build.cells.insert((4, -31, -18), FLOOR.into());
        let dst = b.0.inputs["st3b.sel"][0];
        b.path(
            "st_ctl_s1",
            &[
                ts_out,
                (-41, -2, ts_out.2),
                (-41, -2, 124),
                (-22, -2, 124),
                (-22, -2, dst.2),
                dst,
            ],
            true,
            true,
        )?;
    }

    // `ld_a0` -> `lb01.sel` & `lb23.sel` (`Y = -2`):
    {
        // Opaque ceiling above `ld_a1_tr` at `(132, -32, -12)` prevents `[DIAG_UP]` into `ld_a0_up` at `(132, -31, -13)`:
        b.put((132, -31, -12), FLOOR)?;
        let (in_pt, out_pt) = glass_tower_up(&mut b.0, "ld_a0_up", 130, -14, -32, -2, Dir::West, Dir::East)?;
        b.feed_tower("ld_a0_in", &[(126, -32, -14), in_pt], true)?;
        b.path_with_span("ld_a0_up", &[out_pt, (134, -2, 84)], false, false, 10)?;
        b.path("ld_a0_01", &[(134, -2, 10), b.0.inputs["lb01.sel"][0]], true, true)?;
        b.path("ld_a0_23", &[(134, -2, 84), b.0.inputs["lb23.sel"][0]], true, true)?;
    }
    // `ld_a1` -> `lhalf1.sel` (`Y = 18`) AND `lbyte.sel` (`Y = -2`):
    {
        let (in_pt, out_pt) = glass_tower_up(&mut b.0, "ld_a1h_up", 140, -12, -32, 18, Dir::West, Dir::East)?;
        b.feed_tower("ld_a1h_in", &[(136, -32, -12), in_pt], true)?;
        b.path(
            "ld_a1h_up",
            &[out_pt, (144, 18, 46), b.0.inputs["lhalf1.sel"][0]],
            false,
            true,
        )?;
    }
    {
        // `Z = -14` is free east of `ld_a0_up` (`X = 130..132`), so branch `addr1` north to `Z = -14` for `ld_a1b_up`!
        let (in_pt, out_pt) = glass_tower_up(&mut b.0, "ld_a1b_up", 150, -14, -32, -2, Dir::West, Dir::East)?;
        b.feed_tower("ld_a1b_in", &[(136, -32, -12), (136, -32, -14), in_pt], true)?;
        b.path(
            "ld_a1b_up",
            &[out_pt, (154, -2, 10), b.0.inputs["lbyte.sel"][0]],
            false,
            true,
        )?;
    }

    // =========================================================================
    // 8. Sign Extension (`msign_sel`, `msign_b`, `msign_hi`, `fanout_sign8`)
    // =========================================================================
    b.0.place("msign_sel", &mux1, (172, 18, 58))?;
    b.0.place("msign_b", &mux1, (182, 18, 42))?;
    b.0.place("msign_hi", &mux1, (182, 18, 60))?;

    // `ld_s0` -> `msign_sel.sel` (`(171, 16, 56)`):
    {
        let (in_pt, out_pt) = glass_tower_up(&mut b.0, "ld_s0_up", 162, -18, -32, 16, Dir::West, Dir::East)?;
        b.feed_tower("ld_s0_in", &[(158, -32, -18), in_pt], true)?;
        b.path(
            "ld_s0_up",
            &[out_pt, (166, 16, 56), b.0.inputs["msign_sel.sel"][0]],
            false,
            true,
        )?;
    }
    // `ld_u` -> `msign_b.sel` (`(181, 16, 40)`) & `msign_hi.sel` (`(181, 16, 58)`):
    // Runs south at `X = 179, Y = 16` (strictly east of `msign_sel` which ends at `X = 178`!).
    {
        let (in_pt, out_pt) = glass_tower_up(&mut b.0, "ld_u_up", 174, -10, -32, 16, Dir::West, Dir::East)?;
        b.feed_tower("ld_u_in", &[(170, -32, -10), in_pt], true)?;
        b.path_with_span("ld_u_up", &[out_pt, (179, 16, out_pt.2), (179, 16, 58)], false, false, 10)?;
        b.path("ld_u_b", &[(179, 16, 40), b.0.inputs["msign_b.sel"][0]], true, true)?;
        b.path("ld_u_hi", &[(179, 16, 58), b.0.inputs["msign_hi.sel"][0]], true, true)?;
    }

    // Emit Byte 0 (`lo0`) first so `sb_tap` can cleanly tap `(168, 14, 14)` without collision!
    for bit in 0..8 {
        let y = 2 * bit as i32;
        b.path(
            &format!("lo0_{bit}"),
            &[
                b.0.outputs["lbyte.y"][bit],
                (168, y, 14),
                (168, y, 16),
                (229, y, 16),
                (229, y, 112),
                b.0.inputs["lgate.b"][bit],
            ],
            true,
            true,
        )?;
    }

    // `byte[7]` tapped from `(168, 14, 14)` -> climb `+4` to `Y = 18` -> `msign_b.a` (`42`) & `msign_sel.a` (`58`):
    b.path(
        "sb_tap",
        &[
            (168, 14, 14),
            (168, 14, 12),
            (168, 18, 8),
            (170, 18, 8),
            (170, 18, 58),
        ],
        true,
        false,
    )?;
    b.path("ms_a", &[(170, 18, 58), b.0.inputs["msign_sel.a"][0]], false, true)?;
    b.path("msb_a", &[(170, 18, 42), b.0.inputs["msign_b.a"][0]], true, true)?;

    // `half_hi[7]` (`(158, 34, 54)`) -> drop `-16` via `spiral_drop_down` at `(166, 56)` (`Y = 34 -> 18`,
    // `Dir::West -> Dir::South` -> exits at `(167, 18, 60)` -> south to `Z = 62` -> `msign_sel.b` at `(171, 18, 62)`!):
    {
        let tap = yh1_7_tap.unwrap();
        let (in_pt, out_pt) = spiral_drop_down(&mut b.0, "sh_dn", 166, 56, 34, 18, Dir::West, Dir::South)?;
        b.feed_tower("sh_in", &[tap, (158, 34, in_pt.2), in_pt], true)?;
        b.path(
            "ms_b",
            &[out_pt, (out_pt.0, 18, 62), b.0.inputs["msign_sel.b"][0]],
            true,
            true,
        )?;
    }

    // `msign_sel.y` -> `msign_hi.a`:
    b.path("msh_a", &[b.0.outputs["msign_sel.y"][0], b.0.inputs["msign_hi.a"][0]], true, true)?;

    // `ld_isb` (stops at Z=38 -> runs east at X=204) & `ld_s1` (continues to Z=112 -> runs west at X=198):
    {
        let (in_pt, out_pt) = glass_tower_up(&mut b.0, "ld_isb_up", 200, -24, -24, -2, Dir::West, Dir::East)?;
        b.feed_tower("ld_isb_in", &[(196, -24, -24), in_pt], true)?;
        b.path(
            "ld_isb_up",
            &[out_pt, (204, -2, 38), b.0.inputs["lout1.sel"][0]],
            false,
            true,
        )?;
    }
    {
        let (in_pt, out_pt) = glass_tower_up(&mut b.0, "ld_s1_up", 194, -16, -32, -2, Dir::West, Dir::East)?;
        b.feed_tower("ld_s1_in", &[(190, -32, -16), in_pt], true)?;
        b.path_with_span("ld_s1_up", &[out_pt, (198, -2, 112)], false, false, 10)?;
        b.path("ld_s1_2", &[(198, -2, 76), b.0.inputs["lout2.sel"][0]], true, true)?;
        b.path("ld_s1_3", &[(198, -2, 112), b.0.inputs["lout3.sel"][0]], true, true)?;
    }

    // Fan out `sign_b` (`msign_b.y` at `(188, 18, 44)`) and `sign_hi` (`msign_hi.y` at `(188, 18, 62)`):
    b.path(
        "sb_drop",
        &[
            b.0.outputs["msign_b.y"][0],
            (190, 18, 44),
            (190, 18, 48),
            (188, 18, 48),
            (188, 14, 44),
            (188, 14, 43),
            (190, 14, 43),
        ],
        true,
        false,
    )?;
    fanout_sign8(&mut b, 191, 44, "sb")?;
    for bit in 0..8 {
        let y = 2 * bit as i32;
        b.path(&format!("sb_out_{bit}"), &[(210, y, 44), b.0.inputs["lout1.b"][bit]], false, true)?;
    }

    b.path_with_span(
        "shi_trunk",
        &[b.0.outputs["msign_hi.y"][0], (190, 18, 62), (190, 18, 108)],
        true,
        false,
        12,
    )?;
    for (z_lane, tag, dst_key) in [(78, "shi2", "lout2.a"), (114, "shi3", "lout3.a")] {
        b.path(
            &format!("{tag}_drop"),
            &[
                (190, 18, z_lane - 6),
                (188, 18, z_lane - 6),
                (188, 14, z_lane - 2),
                (188, 14, z_lane - 1),
                (190, 14, z_lane - 1),
            ],
            true,
            false,
        )?;
        fanout_sign8(&mut b, 191, z_lane, tag)?;
        for bit in 0..8 {
            let y = 2 * bit as i32;
            b.path(
                &format!("{tag}_out_{bit}"),
                &[(210, y, z_lane), b.0.inputs[dst_key][bit]],
                false,
                true,
            )?;
        }
    }

    // =========================================================================
    // 9. Stage 5: Lift Aligned Bytes 1..3 into `lgate.b[8..32]` via `glass_tower_up`
    //    Replaces 60-block `lo1/2/3` horizontal climbs with a single 3-block tower column!
    // =========================================================================
    for bit in 0..8 {
        let y = 2 * bit as i32;

        // Byte 1 (`Y = 0..14 -> 16..30`): `glass_tower_up` at `X = 224..226, Z = 33 + 3*bit` (33..55)
        let (u1_in, u1_out) = glass_tower_up(
            &mut b.0,
            &format!("lo1_up_{bit}"),
            224,
            33 + 3 * bit as i32,
            y,
            y + 16,
            Dir::West,
            Dir::East,
        )?;
        b.feed_tower(
            &format!("lo1_in_{bit}"),
            &[b.0.outputs["lout1.y"][bit], (220, y, 42), (220, y, u1_in.2), u1_in],
            true,
        )?;
        b.path(
            &format!("lo1_up_{bit}"),
            &[u1_out, (229, y + 16, u1_out.2), (229, y + 16, 112), b.0.inputs["lgate.b"][8 + bit]],
            false,
            true,
        )?;

        // Byte 2 (`Y = 0..14 -> 32..46`): `glass_tower_up` at `X = 224..226, Z = 68 + 3*bit` (68..90)
        let (u2_in, u2_out) = glass_tower_up(
            &mut b.0,
            &format!("lo2_up_{bit}"),
            224,
            68 + 3 * bit as i32,
            y,
            y + 32,
            Dir::West,
            Dir::East,
        )?;
        b.feed_tower(
            &format!("lo2_in_{bit}"),
            &[b.0.outputs["lout2.y"][bit], (220, y, 80), (220, y, u2_in.2), u2_in],
            true,
        )?;
        b.path(
            &format!("lo2_up_{bit}"),
            &[u2_out, (229, y + 32, u2_out.2), (229, y + 32, 112), b.0.inputs["lgate.b"][16 + bit]],
            false,
            true,
        )?;

        // Byte 3 (`Y = 0..14 -> 48..62`): `glass_tower_up` at `X = 224..226, Z = 104 + 3*bit` (104..126)
        let (u3_in, u3_out) = glass_tower_up(
            &mut b.0,
            &format!("lo3_up_{bit}"),
            224,
            104 + 3 * bit as i32,
            y,
            y + 48,
            Dir::West,
            Dir::East,
        )?;
        b.feed_tower(
            &format!("lo3_in_{bit}"),
            &[b.0.outputs["lout3.y"][bit], (220, y, 116), (220, y, u3_in.2), u3_in],
            true,
        )?;
        b.path(
            &format!("lo3_up_{bit}"),
            &[u3_out, (229, y + 48, u3_out.2), (229, y + 48, 112), b.0.inputs["lgate.b"][24 + bit]],
            false,
            true,
        )?;
    }

    // Expose `rdata[0..32]` from `lgate.y[0..32]` (`(232, 2*bit, 110)`):
    let rdata = b.0.outputs["lgate.y"].clone();
    b.0.outputs.insert("rdata".into(), rdata);

    Ok(b.0)
}
