//! Binary32 operand unpacking and dedicated right-shift hardware.
//! At a two-block bit pitch, adjacent diagonal stairs would short. Send
//! even and odd lanes down separate banks. For a shift by d, lift the
//! bypass d blocks and drop the selected path d blocks, so each travels
//! only half the full vertical distance. The last step swaps banks.
use crate::{
    hardware::{Point, Tile},
    pla::{repeater, DUST},
    HdlError,
};
const GLASS: &str = "minecraft:glass";
const A: &str = "minecraft:blue_concrete";
const B: &str = "minecraft:cyan_concrete";
const META: &str = "minecraft:magenta_concrete";
const P: &str = "minecraft:orange_concrete";
const X: i32 = 117;
const CYAN: &str = "minecraft:cyan_concrete";
const SELECT: &str = "minecraft:yellow_concrete";
const LOST: &str = "minecraft:red_concrete";
const SUB: &str = "minecraft:comparator[facing=north,mode=subtract,powered=false]";

#[derive(Clone, Copy)]
struct Stage {
    index: i32,
    start: i32,
    base: i32,
    step: i32,
    count: i32,
    width: i32,
    mux: i32,
    rise: i32,
    control: i32,
}

impl Stage {
    // Cross between the descending position and rising bias buses.
    fn feed(self) -> i32 {
        if self.index == 4 {
            self.mux - 6
        } else {
            self.mux
        }
    }
}

// All six discarded groups end at the same bit level. The bottom
// of each subsequent stage advances by the previous stage's span.
const STICKY_Y: i32 = 60;
const STICKY_X: i32 = 101;
fn stages() -> Vec<Stage> {
    let (mut start, mut base, mut count) = (13, -2_i32, 49);
    let mut result = vec![];
    for index in (0..6).rev() {
        let step = 1_i32 << index;
        let rise = if step == 1 { 0 } else { step };
        let width = count.min(24 + step - 1);
        // Reserve a flat refresh after every 13 steps. The last stair
        // can land directly against the repeater feeding the comparator.
        let len = step.max(2) + 2 * ((step - 1) / 13);
        let mux = start + 3 * ((6 + len + 2) / 3);
        // The 16-bit select crosses between the two ramps. The 8-bit
        // select passes under the adder. The three low selects rise
        // together with their local fanout after crossing underneath.
        let control = match index {
            5 => 24,
            4 => 40,
            _ => 20 + 2 * index,
        };
        debug_assert_eq!(base + 2 * (step - 1), STICKY_Y);
        result.push(Stage {
            index,
            start,
            base,
            step,
            count,
            width,
            mux,
            rise,
            control,
        });
        start = mux + 3;
        base += rise;
        count = width;
    }
    result
}
fn lane(j: i32) -> i32 {
    80 + 12 * (j % 2)
}
fn window_pin(i: i32) -> (i32, i32) {
    let last = *stages().last().unwrap();
    (last.base + last.rise + i / 3 * 6, last.mux + 3 + i % 3 * 6)
}

impl super::Fp32Mul {
    /// Output dust after each barrel stage, indexed by the select bit.
    /// Stage 5 shifts by 32 first. Stage 0 ends at the rounding window.
    pub fn shift_stage_probes() -> [Vec<Point>; 6] {
        let plan = stages();
        std::array::from_fn(|i| {
            let s = plan[5 - i];
            (0..s.width)
                .map(|j| (lane(j), s.base + s.rise + 2 * j, s.mux + 3))
                .collect()
        })
    }

    /// LSB-first dust contacts for the six selects, the per-stage discard
    /// flags and the final 23 fraction bits with guard at bit zero.
    pub fn shift_probes() -> [(&'static str, Vec<Point>); 3] {
        let stages = stages();
        let last = stages.last().unwrap();
        [
            (
                "shift",
                stages
                    .iter()
                    .rev()
                    .map(|s| (if s.index <= 3 { 110 } else { X + 1 }, s.control, s.feed()))
                    .collect(),
            ),
            (
                "lost",
                stages
                    .iter()
                    .rev()
                    .map(|s| (98, STICKY_Y, s.mux - 3))
                    .collect(),
            ),
            (
                "window",
                (0..24)
                    .map(|j| (lane(j), last.base + last.rise + 2 * j, last.mux + 3))
                    .collect(),
            ),
        ]
    }
}
const CTRL: [(i32, i32); 2] = [(54, 142), (60, 154)];
fn header_pin(i: i32) -> (i32, i32) {
    [(102, 136), (102, 148)][i as usize]
}
struct Board {
    t: Tile,
    color: &'static str,
}
impl Board {
    fn put(&mut self, p: Point, state: &str) -> Result<(), HdlError> {
        if let Some(prev) = self.t.build.cells.insert(p, state.into()) {
            return Err(HdlError::Layout(format!(
                "FP multiplier collision {p:?}: {prev} and {state}"
            )));
        }
        Ok(())
    }
    fn on(&mut self, (x, y, z): Point, block: &str) -> Result<(), HdlError> {
        self.put((x, y - 1, z), self.color)?;
        self.put((x, y, z), block)
    }
    fn dust(&mut self, p: Point, n: &str) -> Result<(), HdlError> {
        self.on(p, DUST)?;
        self.t.build.labels.insert(p, n.into());
        Ok(())
    }
    fn rep(&mut self, p: Point, face: &str) -> Result<(), HdlError> {
        self.on(p, &repeater(face))
    }
    fn input(&mut self, bus: &str, x: i32, y: i32, z: i32) -> Result<(), HdlError> {
        self.put((x, y, z), self.color)?;
        let pin = (x, y, z - 1);
        self.put(pin, "minecraft:lever[face=wall,facing=north,powered=false]")?;
        self.t.inputs.entry(bus.into()).or_default().push(pin);
        Ok(())
    }
    // Each diode injects one term of an OR. Transfer the accumulated
    // value across to the opposite glass column every five bit levels.
    fn collect(
        &mut self,
        x: i32,
        z: i32,
        levels: i32,
        from_south: bool,
        terms: i32,
        net: &str,
    ) -> Result<(i32, i32), HdlError> {
        let color = self.color;
        self.color = GLASS;
        let mut col = x;
        for i in 0..levels {
            let y = 2 * i;
            if i > 0 {
                self.dust((if col == x { x - 1 } else { x + 3 }, y - 1, z), net)?;
            }
            self.dust((col, y, z), net)?;
            if i < terms {
                self.rep(
                    (col, y, z + if from_south { 1 } else { -1 }),
                    if from_south { "south" } else { "north" },
                )?;
            }
            if i % 5 == 4 && i + 1 < levels {
                self.rep((x + 1, y, z), if col == x { "west" } else { "east" })?;
                col = if col == x { x + 2 } else { x };
                self.dust((col, y, z), net)?;
            }
        }
        self.color = color;
        Ok((col, (levels - 1) * 2))
    }
    fn operand(&mut self, bus: &str, base: i32, a: bool) -> Result<(), HdlError> {
        self.color = if a { A } else { B };
        let lane = if a { -2 } else { -4 };
        let frac = format!("{bus}_nz");
        let hidden = format!("{bus}_implicit");
        let (fx, fy) = self.collect(base + 1, -9, 23, true, 23, &frac)?;
        let input = base - 2;
        let hx = input - 2;
        let hy = 46;
        for i in 0..24 {
            let y = 2 * i;
            let bit = format!("{bus}_{i}");
            let (start, n) = if i == 23 {
                self.rep((hx, hy, -11), "north")?;
                for z in -10..=lane {
                    self.dust((hx, y, z), &hidden)?;
                }
                (hx, &hidden)
            } else {
                self.front_lane(bus, input, y, -6, &bit)?;
                self.rep((base - 1, y, -6), "west")?;
                self.put((base, y, -6), self.color)?;
                for z in -7..=lane {
                    self.dust((base + 1, y, z), &bit)?;
                }
                if (i / 5) % 2 == 1 {
                    for x in base + 2..=base + 3 {
                        self.dust((x, y, -7), &bit)?;
                    }
                }
                (base + 1, &bit)
            };
            // Both mantissas run west along the front of the core. B
            // wraps the corner to enter the second row from the west.
            let bend = if a { 0 } else { -3 };
            for x in bend..start {
                if x == start - 1 || (a && x == 7) {
                    self.rep((x, y, lane), "east")?;
                } else {
                    self.dust((x, y, lane), n)?;
                }
            }
            if a {
                self.rep((0, y, -1), "north")?;
                self.dust((0, y, 0), n)?;
            } else {
                for z in -3..=1 {
                    if z == -2 {
                        self.rep((-3, y, z), "north")?;
                    } else {
                        self.dust((-3, y, z), n)?;
                    }
                }
                for x in -2..0 {
                    self.dust((x, y, 1), n)?;
                }
                self.rep((0, y, 1), "west")?;
            }
        }
        let rail = if a { -24 } else { -18 };
        // The hidden bit is the OR of the eight exponent lanes.
        // The descending stair ends at its native fraction height.
        for i in 0..8 {
            let y = 46 + 2 * i;
            let n = format!("{bus}_side_{i}");
            self.front_lane(bus, input, y, rail, &n)?;
            let z = -30 - 2 * i - if i >= 4 { 2 } else { 0 };
            self.rep((input - 1, y, z), "east")?;
            self.dust((hx, y, z), &hidden)?;
            if i > 0 && i != 4 {
                self.dust((hx, y - 1, z + 1), &hidden)?;
            }
            if i == 4 {
                self.rep((hx, y, z + 1), "north")?;
                self.dust((hx, y, z + 2), &hidden)?;
                self.dust((hx, y - 1, z + 3), &hidden)?;
            }
            self.exponent_lane(input, y, rail, &n, !a)?;
        }
        for z in -29..=-12 {
            let h = if a {
                44 + ((z + 18i32).abs() - 1).clamp(0, 2)
            } else {
                46
            };
            if matches!(z, -28 | -13) {
                self.rep((hx, h, z), "north")?;
            } else {
                self.dust((hx, h, z), &hidden)?;
            }
        }
        let sign = format!("{bus}_side_8");
        let z = if a { -9 } else { -6 };
        self.front_lane(bus, input, 62, z, &sign)?;
        for x in input + 1..=26 {
            if matches!(x, 10 | 23) {
                self.rep((x, 62, z), "west")?;
            } else {
                self.dust((x, 62, z), &sign)?;
            }
        }
        self.rep((fx, fy, -10), "south")?;
        for z in (if a { rail } else { -13 })..=-11 {
            if z == -16 {
                self.rep((fx, fy, z), "south")?;
            } else {
                self.dust((fx, fy, z), &frac)?;
            }
        }
        if !a {
            for x in fx + 1..=25 {
                let h = 44 + (x - 9).clamp(0, 4);
                if matches!(x, 8 | 22) {
                    self.rep((x, h, -13), "west")?;
                } else {
                    self.dust((x, h, -13), &frac)?;
                }
            }
            for z in -18..=-14 {
                self.dust((25, 48 - (-z - 13i32).min(4), z), &frac)?;
            }
        }
        for x in (if a { fx + 1 } else { 26 })..=76 {
            let h = 44 - (x - 32).clamp(0, 6);
            if matches!(x, 13 | 27 | 41 | 55 | 69) {
                self.rep((x, h, rail), "west")?;
            } else {
                self.dust((x, h, rail), &frac)?;
            }
        }
        Ok(())
    }
    fn front_lane(&mut self, bus: &str, x: i32, y: i32, end: i32, n: &str) -> Result<(), HdlError> {
        self.input(bus, x, y, -50)?;
        for z in -49..=end {
            if matches!(z, -49 | -37 | -26 | -13) {
                self.rep((x, y, z), "north")?;
            } else {
                self.dust((x, y, z), n)?;
            }
        }
        Ok(())
    }
    fn product(&mut self) -> Result<(), HdlError> {
        self.color = P;
        for i in 0..48 {
            let y = 2 * i;
            let n = format!("product_{i}");
            let x = lane(i + 1);
            self.rep((77, y, 10), "west")?;
            let tap = lead::input_x(i);
            for u in 78..=if i >= 23 { tap } else { x } {
                if u == 90 {
                    self.rep((u, y, 10), "west")?;
                } else {
                    self.dust((u, y, 10), &n)?;
                }
            }
            self.rep((x, y, 11), "north")?;
            self.dust((x, y, 12), &format!("data_5_{}", i + 1))?;
            if i >= 23 {
                self.rep((tap, y, 11), "north")?;
            }
        }
        self.encoder()?;
        for s in stages() {
            self.discard(s)?;
            self.select(s)?;
            self.shift(s)?;
        }
        self.sticky_bus()?;
        self.rounder()
    }
    // A diode on each discarded lane feeds one ascending OR per stage.
    fn discard(&mut self, s: Stage) -> Result<(), HdlError> {
        let mut col = 96;
        let lost = format!("lost_{}", s.index);
        for j in 0..s.step {
            let y = s.base + 2 * j;
            self.color = LOST;
            let n = format!("data_{}_{j}", s.index);
            let x = lane(j);
            for u in x + 1..=col {
                if u == x + 1 || (x == 80 && u == 94) {
                    self.rep((u, y, s.start), "west")?;
                } else {
                    self.dust((u, y, s.start), &n)?;
                }
            }
            self.rep((col, y, s.start + 1), "north")?;
            self.color = GLASS;
            if j > 0 {
                self.dust((if col == 96 { 95 } else { 99 }, y - 1, s.start + 2), &lost)?;
            }
            self.dust((col, y, s.start + 2), &lost)?;
            if j % 5 == 4 && y < STICKY_Y {
                self.rep(
                    (97, y, s.start + 2),
                    if col == 96 { "west" } else { "east" },
                )?;
                col = 194 - col;
                self.dust((col, y, s.start + 2), &lost)?;
            }
        }
        self.color = LOST;
        let y = STICKY_Y;
        let z = s.mux;
        self.rep((col, y, s.start + 3), "north")?;
        for x in col..98 {
            self.dust((x, y, s.start + 4), &lost)?;
        }
        for w in s.start + 4..=z - 3 {
            if (w - s.start) % 13 == 2 {
                self.rep((98, y, w), "north")?;
            } else {
                self.dust((98, y, w), &lost)?;
            }
        }
        // Subtract the complement of the local stage enable from the
        // refreshed discard flag. The side repeater restores a full 15.
        self.rep((98, y, z - 2), "north")?;
        self.on((98, y, z - 1), SUB)?;
        self.color = SELECT;
        self.rep((95, y, z), "west")?;
        self.put((96, y, z), SELECT)?;
        self.put(
            (96, y, z - 1),
            "minecraft:redstone_wall_torch[facing=north,lit=true]",
        )?;
        self.rep((97, y, z - 1), "west")?;
        self.color = LOST;
        self.dust((98, y, z), &format!("discard{}", s.index))?;
        self.dust((99, y, z), &format!("discard{}", s.index))?;
        self.rep((100, y, z), "west")?;
        Ok(())
    }
    // Each gate injects directly at its own mux. Only a single sticky
    // wire leaves the shifter, next to guard and the retained low bit.
    fn sticky_bus(&mut self) -> Result<(), HdlError> {
        let taps = stages().into_iter().map(|s| s.mux).collect::<Vec<_>>();
        let y = STICKY_Y;
        let end = *taps.last().unwrap();
        let mut run = 0;
        for z in taps[0]..=end {
            run += 1;
            if run == 14 || (run == 13 && taps.contains(&(z + 1))) {
                self.rep((STICKY_X, y, z), "north")?;
                run = 0;
            } else {
                self.dust((STICKY_X, y, z), "sticky")?;
            }
        }
        for x in STICKY_X + 1..=X {
            if x == 102 || x == X {
                self.rep((x, y, end), "west")?;
            } else {
                self.dust((x, y, end), "sticky")?;
            }
        }
        Ok(())
    }
    // Lift a single line at the edge of the shifter. Feed all four
    // select columns from this point, keeping the inverter local.
    fn lift_select(&mut self, s: Stage) -> Result<(), HdlError> {
        let n = format!("select_{}_false", s.index);
        let z = s.mux;
        for x in 97..=109 {
            if x == 109 || x == 103 {
                self.rep((x, s.control, z), "east")?;
            } else {
                self.dust((x, s.control, z), &n)?;
            }
        }
        self.color = GLASS;
        let mut x = 96;
        for i in 0..=(52 - s.control) / 2 {
            let h = s.control + 2 * i;
            if i > 0 {
                self.dust((x, h - 1, z + 1), &n)?;
            }
            self.dust((x, h, z), &n)?;
            if matches!(i, 4 | 8 | 12) {
                self.rep((95, h, z), if x == 96 { "east" } else { "west" })?;
                x = 190 - x;
                self.dust((x, h, z), &n)?;
            }
        }
        Ok(())
    }
    fn select(&mut self, s: Stage) -> Result<(), HdlError> {
        self.color = SELECT;
        if s.index <= 2 {
            self.lift_select(s)?;
            self.color = SELECT;
        }
        for (inverse, left, right) in [(false, 78, 94), (true, 84, 88)] {
            let n = format!("select_{}_{inverse}", s.index);
            let cy = if s.index <= 2 { 52 } else { s.control };
            // Stage 4 enters six blocks before its mux to avoid the bias bus.
            let z = s.feed()
                - if inverse {
                    if s.index == 4 {
                        3
                    } else {
                        6
                    }
                } else {
                    0
                };
            let offset = s.mux - z;
            let split = if s.index == 4 {
                108
            } else if s.index <= 2 {
                94
            } else {
                101
            };
            if inverse {
                let sel = format!("select_{}_false", s.index);
                for w in z..s.feed() {
                    self.dust((split, cy, w), &sel)?;
                }
                self.rep((split - 1, cy, z), "east")?;
                self.put((split - 2, cy, z), SELECT)?;
                self.put(
                    (split - 3, cy, z),
                    "minecraft:redstone_wall_torch[facing=west,lit=true]",
                )?;
            }
            for x in left..=if inverse {
                split - 4
            } else if s.index <= 2 {
                93
            } else if s.index == 3 {
                109
            } else {
                X
            } {
                let w = if !inverse && x <= 100 { s.mux } else { z };
                let refresh = match (inverse, s.index) {
                    (true, 4) => x == 96,
                    (true, _) => false,
                    (false, 0..=2) => matches!(x, 93 | 82),
                    (false, 4) => matches!(x, 109 | 104 | 96 | 82),
                    (false, 3) => matches!(x, 109 | 96 | 82),
                    (false, _) => matches!(x, X | 104 | 96 | 82),
                };
                if refresh {
                    self.rep((x, cy, w), "east")?;
                } else {
                    self.dust((x, cy, w), &n)?;
                }
            }
            if !inverse {
                for w in z..s.mux {
                    self.dust((100, cy, w), &n)?;
                }
            }
            for x in [left, right] {
                let base = cy + if inverse { 2 } else { 0 };
                let dir = if x == 78 || x == 88 { -1 } else { 1 };
                if inverse {
                    for k in 1..=offset {
                        if k == 1 {
                            self.rep((x, cy, z + k), "north")?;
                        } else {
                            self.dust((x, cy + (k - 2).min(2), z + k), &n)?;
                        }
                    }
                }
                self.color = GLASS;
                // Keep refreshes on the input side. The first contact
                // of the next stage now sits three blocks past this mux.
                let mut col = s.mux;
                let top = s.base + s.rise + 2 * (s.width - 1);
                for j in 0..=(top - base) / 2 {
                    let y = base + 2 * j;
                    if j > 0 {
                        self.dust(
                            // The east side of this riser is the local
                            // discard-enable tap, so climb behind it.
                            if j == 1 || (x == 94 && col == s.mux) {
                                (x, y - 1, col + 1)
                            } else {
                                (x + dir, y - 1, col)
                            },
                            &n,
                        )?;
                        self.dust((x, y, col), &n)?;
                    }
                    if j % 4 == 3 && y < top {
                        self.rep(
                            (x, y, s.mux - 1),
                            if col == s.mux { "south" } else { "north" },
                        )?;
                        col = 2 * s.mux - 2 - col;
                        self.dust((x, y, col), &n)?;
                    } else if col != s.mux {
                        self.dust((x, y, s.mux - 1), &n)?;
                        self.dust((x, y, s.mux), &n)?;
                    }
                }
                self.color = SELECT;
            }
        }
        Ok(())
    }
    // Each destination has a pair of subtract comparators. Disable the
    // unselected input with a full-strength side signal and wire-OR the pair.
    fn shift(&mut self, s: Stage) -> Result<(), HdlError> {
        for j in 0..s.count {
            self.color = CYAN;
            let n = format!("data_{}_{j}", s.index);
            let x = lane(j);
            let y = s.base + 2 * j;
            self.dust((x, y, s.start), &n)?;
            self.rep((x, y, s.start + 1), "north")?;
            self.dust((x, y, s.start + 2), &n)?;
            for shift in [false, true] {
                let k = if shift { j - s.step } else { j };
                if k < 0 || k >= s.width {
                    continue;
                }
                let side = if k % 2 == 0 { 1 } else { -1 };
                let u = lane(k) + if shift { 2 * side } else { 0 };
                if shift {
                    for v in x.min(u)..=x.max(u) {
                        if v != x {
                            self.dust((v, y, s.start + 2), &n)?;
                        }
                    }
                }
                let h = s.base + s.rise + 2 * k;
                let mut z = s.start + 4;
                self.rep((u, y, z - 1), "north")?;
                self.color = if shift {
                    "minecraft:blue_concrete"
                } else {
                    GLASS
                };
                self.dust((u, y, z), &n)?;
                for t in 1..=(h - y).abs() {
                    let level = y + t * (h - y).signum();
                    z += 1;
                    self.dust((u, level, z), &n)?;
                    if t % 13 == 0 && level != h {
                        self.rep((u, level, z + 1), "north")?;
                        self.dust((u, level, z + 2), &n)?;
                        z += 2;
                    }
                }
                self.color = CYAN;
                for w in z + 1..s.mux - 1 {
                    self.dust((u, h, w), &n)?;
                }
                self.rep((u, h, s.mux - 1), "north")?;
                self.on((u, h, s.mux), SUB)?;
                let dx = if shift { side } else { -side };
                self.color = SELECT;
                self.rep((u + dx, h, s.mux), if dx == 1 { "east" } else { "west" })?;
            }
        }
        self.color = "minecraft:lime_concrete";
        for k in 0..s.width {
            let x = lane(k);
            let y = s.base + s.rise + 2 * k;
            let n = format!("merged_{}_{k}", s.index);
            for dx in 0..=if k + s.step < s.count { 2 } else { 0 } {
                self.dust((x + if k % 2 == 0 { dx } else { -dx }, y, s.mux + 1), &n)?;
            }
            self.rep((x, y, s.mux + 2), "north")?;
        }
        Ok(())
    }
}
pub(super) fn attach(mut core: Tile) -> Result<Tile, HdlError> {
    for p in core.inputs.values().flatten() {
        core.build.cells.remove(p);
        core.build.cells.remove(&(p.0, p.1 - 1, p.2));
    }
    core.inputs.clear();
    core.outputs.clear();
    let mut b = Board {
        t: core,
        color: META,
    };
    b.operand("a", 20, true)?;
    b.operand("b", 6, false)?;
    b.exponent()?;
    b.product()?;
    b.input_flags()?;
    b.controller()?;
    Ok(b.t)
}
#[path = "fp_control.rs"]
mod control;
#[path = "fp_flags.rs"]
mod flags;
#[path = "fp_round.rs"]
mod round;

#[path = "fp_exp.rs"]
mod exp;
#[path = "fp_lead.rs"]
mod lead;

// The embedded exponent adder uses undirected dust and faces west.
// Rotate the horizontal components along with their coordinates.
fn south(state: &str) -> String {
    state
        .replace("facing=north", "facing=temp")
        .replace("facing=west", "facing=north")
        .replace("facing=south", "facing=west")
        .replace("facing=east", "facing=south")
        .replace("facing=temp", "facing=east")
}

#[path = "fp_sync.rs"]
mod sync;
