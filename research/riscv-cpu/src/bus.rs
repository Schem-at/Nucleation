//! Buses with a two-block bit pitch in which every bit arrives on the same game tick.
//!
//! A [`Path`] is one dust line drawn cell by cell. A [`Bus`] draws one path per bit and builds
//! them together: each path gets a repeater at least every [`MAX_DUST_RUN`] blocks, then the
//! shorter paths are padded with repeater delay until all bits take equally long.
//!
//! Orientation: along the signal, **bit 0 is the leftmost lane**. Corners keep it that way, so
//! two ports that both follow the rule connect without crossing lanes.

use crate::contract::{
    add, neg, right_of, scale, BuiltTile, BIT_PITCH, DOWN, EAST, GLASS, MAX_DUST_RUN, NORTH, P3,
    SLAB, SOUTH, STONE, UP, WEST,
};

pub(crate) const LANE: &str = "minecraft:light_blue_concrete";
pub(crate) const CONTROL: &str = "minecraft:orange_concrete";
const MERGE: &str = "minecraft:lime_concrete";

/// Repeater delay settings are 1 to 4, each worth two game ticks.
const MAX_SETTING: u32 = 4;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Piece {
    Wire(P3, &'static str),
    /// Two torches of a descending ladder, 4 blocks and 4 gt. Fields: top block, flow.
    Ladder {
        block: P3,
        flow: P3,
    },
    /// A solid block with a torch behind it: 2 blocks and 2 gt, output inverted.
    Not {
        block: P3,
        flow: P3,
    },
}

/// One dust line, drawn like a turtle: `ahead`, `turn`, `climb`, `descend`, `tower`, `ladder`.
#[derive(Clone, Debug)]
pub struct Path {
    pieces: Vec<Piece>,
    pos: P3,
    flow: P3,
    support: &'static str,
}

impl Path {
    pub fn new(start: P3, flow: P3) -> Self {
        Self::on(start, flow, LANE)
    }

    /// A path whose dust lies on `support`, which must be a solid block.
    pub fn on(start: P3, flow: P3, support: &'static str) -> Self {
        Self {
            pieces: vec![Piece::Wire(start, support)],
            pos: start,
            flow,
            support,
        }
    }

    pub fn pos(&self) -> P3 {
        self.pos
    }

    fn go(mut self, step: P3, support: &'static str) -> Self {
        self.pos = add(self.pos, step);
        self.pieces.push(Piece::Wire(self.pos, support));
        self
    }

    /// `n` more blocks on the level.
    pub fn ahead(self, n: i32) -> Self {
        (0..n).fold(self, |p, _| {
            let (flow, support) = (p.flow, p.support);
            p.go(flow, support)
        })
    }

    /// Straight on, along z, until z has this value.
    pub fn to(self, z: i32) -> Self {
        let n = (z - self.pos.2) * self.flow.2;
        self.ahead(n)
    }

    /// Face another way; the next step goes there.
    pub fn turn(mut self, flow: P3) -> Self {
        self.flow = flow;
        self
    }

    /// A staircase, one up per block ahead.
    pub fn climb(self, n: i32) -> Self {
        (0..n).fold(self, |p, _| {
            let (step, support) = (add(p.flow, UP), p.support);
            p.go(step, support)
        })
    }

    /// A staircase, one down per block ahead.
    pub fn descend(self, n: i32) -> Self {
        (0..n).fold(self, |p, _| {
            let (step, support) = (add(p.flow, DOWN), p.support);
            p.go(step, support)
        })
    }

    /// A slab tower: `height` (odd) up on two columns. It carries signal upwards only.
    pub fn tower(self, height: i32) -> Self {
        assert!(
            height % 2 == 1,
            "a slab tower ends one column ahead, so its height is odd"
        );
        (0..height).fold(self, |p, i| {
            let side = if i % 2 == 0 { p.flow } else { neg(p.flow) };
            p.go(add(side, UP), SLAB)
        })
    }

    /// A torch ladder: down `4 × rungs − 1` in 4 gt per rung, one block ahead.
    pub fn ladder(mut self, rungs: i32) -> Self {
        for i in 0..rungs {
            let block = add(self.pos, if i == 0 { self.flow } else { DOWN });
            self.pieces.push(Piece::Ladder {
                block,
                flow: self.flow,
            });
            self.pos = add(block, scale(DOWN, 3));
        }
        self
    }

    /// Invert the signal. The path continues two blocks ahead, behind the torch.
    pub fn invert(mut self) -> Self {
        self.pieces.push(Piece::Not {
            block: add(self.pos, self.flow),
            flow: self.flow,
        });
        self.pos = add(self.pos, scale(self.flow, 2));
        self
    }

    /// The dust and repeater cells in order.
    pub fn cells(&self) -> Vec<P3> {
        let wire = |p: &Piece| match *p {
            Piece::Wire(p, _) => Some(p),
            _ => None,
        };
        self.pieces.iter().filter_map(wire).collect()
    }

    /// Whether piece `i` may be a repeater: the line runs level and straight through it.
    fn straight(&self, i: usize) -> bool {
        let wire = |i: usize| match self.pieces.get(i) {
            Some(Piece::Wire(p, _)) => Some(*p),
            _ => None,
        };
        let Some(here) = wire(i) else { return false };
        let Some(before) = i.checked_sub(1).and_then(wire) else {
            return false;
        };
        let step = add(here, neg(before));
        let after = if i + 1 == self.pieces.len() {
            self.flow
        } else {
            wire(i + 1).map_or((0, 0, 0), |n| add(n, neg(here)))
        };
        step.1 == 0 && step == after
    }

    /// Repeater positions for the shortest delay, with the last cell always a repeater, plus
    /// the fixed delay of the ladders.
    fn plan(&self) -> Result<(Vec<(usize, u32)>, u32), String> {
        let last = self.pieces.len() - 1;
        if !self.straight(last) {
            return Err(format!(
                "path ends at {:?} without a straight cell to buffer",
                self.pos
            ));
        }
        let (mut reps, mut fixed) = (Vec::new(), 0);
        let (mut run_start, mut candidate) = (0usize, None);
        let mut i = 0;
        while i <= last {
            let through = match self.pieces[i] {
                Piece::Wire(..) => None,
                // The ladder's last dust starts the next run; a torch leaves that to the next cell.
                Piece::Ladder { .. } => Some((4, i)),
                Piece::Not { .. } => Some((2, i + 1)),
            };
            if let Some((gt, start)) = through {
                fixed += gt;
                (run_start, candidate) = (start, None);
                i += 1;
                continue;
            }
            let run = (i - run_start) as i32 + 1;
            if i == last || run > MAX_DUST_RUN {
                let at = if i == last && run <= MAX_DUST_RUN + 1 {
                    Some(last)
                } else {
                    candidate
                };
                let at = at.ok_or_else(|| {
                    format!(
                        "no straight cell for a repeater before {:?}",
                        self.pieces[i]
                    )
                })?;
                reps.push((at, 1));
                (run_start, candidate) = (at + 1, None);
                i = at + 1;
                continue;
            }
            if self.straight(i) {
                candidate = Some(i);
            }
            i += 1;
        }
        Ok((reps, fixed))
    }

    /// The least delay of this path, in game ticks.
    pub fn min_delay(&self) -> Result<u32, String> {
        let (reps, fixed) = self.plan()?;
        Ok(fixed + 2 * reps.len() as u32)
    }

    /// Place the path so that it takes exactly `delay` game ticks.
    pub fn build(&self, tile: &mut BuiltTile, delay: u32) -> Result<(), String> {
        let (mut reps, fixed) = self.plan()?;
        let least = fixed + 2 * reps.len() as u32;
        if delay < least || (delay - least) % 2 == 1 {
            return Err(format!("path needs {least} gt, cannot take {delay}"));
        }
        let mut extra = (delay - least) / 2;
        let pad = |setting: &mut u32, extra: &mut u32| {
            let more = (*extra).min(MAX_SETTING - *setting);
            *setting += more;
            *extra -= more;
        };
        reps.iter_mut().for_each(|(_, s)| pad(s, &mut extra));
        for i in 1..self.pieces.len() {
            if extra > 0 && self.straight(i) && reps.iter().all(|&(j, _)| j != i) {
                let mut setting = 1;
                extra -= 1;
                pad(&mut setting, &mut extra);
                reps.push((i, setting));
            }
        }
        if extra > 0 {
            return Err(format!(
                "path to {:?} is too short to wait {delay} gt",
                self.pos
            ));
        }
        for (i, piece) in self.pieces.iter().enumerate() {
            match *piece {
                Piece::Wire(p, support) => match reps.iter().find(|&&(j, _)| j == i) {
                    Some(&(_, setting)) => {
                        let flow = match self.pieces[i - 1] {
                            Piece::Wire(q, _) => add(p, neg(q)),
                            _ => self.flow,
                        };
                        tile.repeater(p, flow, setting as u8, support);
                    }
                    None => tile.dust(p, support),
                },
                Piece::Ladder { block, flow } => {
                    let far = add(block, flow);
                    tile.set(block, STONE);
                    tile.wall_torch(far, flow, true);
                    tile.dust(add(far, DOWN), STONE);
                    tile.wall_torch(add(block, scale(DOWN, 2)), neg(flow), false);
                    tile.dust(add(block, scale(DOWN, 3)), STONE);
                }
                Piece::Not { block, flow } => {
                    tile.set(block, STONE);
                    tile.wall_torch(add(block, flow), flow, true);
                }
            }
        }
        Ok(())
    }
}

/// The highest slab tower, an odd number, that fits between two repeaters with the dust around it.
const TOWER: i32 = MAX_DUST_RUN - 3;

/// A set of parallel paths, one per bit.
#[derive(Clone, Debug)]
pub struct Bus {
    paths: Vec<Path>,
    stacked: bool,
}

impl Bus {
    /// Bits side by side on one level; bit 0 starts at `start`, the others to its right.
    pub fn flat(start: P3, flow: P3, width: usize) -> Self {
        let step = scale(right_of(flow), BIT_PITCH);
        Self::from_step(start, flow, width, step, false)
    }

    /// As [`Bus::flat`] with the bits in the opposite order: bit 0 is the rightmost lane. Some
    /// component pins are laid out this way; [`Bus::stack`] is where the two orders meet.
    pub fn flat_mirrored(start: P3, flow: P3, width: usize) -> Self {
        Self::from_step(start, flow, width, scale(right_of(flow), -BIT_PITCH), false)
    }

    /// Bits above each other; bit 0 at the bottom. Only level runs and corners are possible.
    pub fn stacked(start: P3, flow: P3, width: usize) -> Self {
        Self::from_step(start, flow, width, scale(UP, BIT_PITCH), true)
    }

    fn from_step(start: P3, flow: P3, width: usize, step: P3, stacked: bool) -> Self {
        let paths = (0..width)
            .map(|b| Path::new(add(start, scale(step, b as i32)), flow))
            .collect();
        Self { paths, stacked }
    }

    fn each(mut self, f: impl Fn(usize, Path) -> Path) -> Self {
        self.paths = self
            .paths
            .into_iter()
            .enumerate()
            .map(|(b, p)| f(b, p))
            .collect();
        self
    }

    pub fn ahead(self, n: i32) -> Self {
        self.each(|_, p| p.ahead(n))
    }

    /// Turn 90° to the left. In a flat bus the outer bits walk further.
    pub fn turn_left(self) -> Self {
        let flat = !self.stacked;
        self.each(|b, p| {
            let extra = if flat { BIT_PITCH * b as i32 } else { 0 };
            let flow = neg(right_of(p.flow));
            p.ahead(extra).turn(flow).ahead(extra)
        })
    }

    /// Turn 90° to the right.
    pub fn turn_right(self) -> Self {
        let (flat, n) = (!self.stacked, self.paths.len());
        self.each(|b, p| {
            let extra = if flat {
                BIT_PITCH * (n - 1 - b) as i32
            } else {
                0
            };
            let flow = right_of(p.flow);
            p.ahead(extra).turn(flow).ahead(extra)
        })
    }

    /// Raise a flat bus by `height`: slab towers of up to 11, three blocks each. Of the two level
    /// blocks behind a tower the first can hold the repeater that the next one needs.
    pub fn lift(self, height: i32) -> Self {
        assert!(!self.stacked, "only a flat bus can change level");
        let mut left = height;
        let mut bus = if height > 1 { self.ahead(2) } else { self };
        while left > 1 {
            let h = left.min(TOWER);
            let h = if h % 2 == 0 { h - 1 } else { h };
            bus = bus.each(|_, p| p.tower(h)).ahead(2);
            left -= h;
        }
        bus.each(|_, p| p.climb(left))
    }

    /// Lower a flat bus by `depth`: torch ladders for whole rungs, stairs for the rest.
    pub fn sink(self, depth: i32) -> Self {
        assert!(!self.stacked, "only a flat bus can change level");
        let rungs = (depth + 1) / 4;
        let stairs = if rungs > 0 {
            depth - (4 * rungs - 1)
        } else {
            depth
        };
        let bus = self.ahead(1);
        let bus = if rungs > 0 {
            bus.each(|_, p| p.ladder(rungs)).ahead(1)
        } else {
            bus
        };
        bus.each(|_, p| p.descend(stairs))
    }

    /// The path of each bit.
    pub fn paths(&self) -> &[Path] {
        &self.paths
    }

    /// Where bit `bit` ends at the moment.
    pub fn position(&self, bit: usize) -> P3 {
        self.paths[bit].pos
    }

    fn flow(&self) -> P3 {
        self.paths[0].flow
    }

    /// Walk every path ahead until all are level with the furthest one.
    fn align(self) -> Self {
        let flow = self.flow();
        let along = move |p: &Path| p.pos.0 * flow.0 + p.pos.2 * flow.2;
        let front = self.paths.iter().map(along).max().unwrap_or(0);
        self.each(|_, p| {
            let gap = front - along(&p);
            p.ahead(gap)
        })
    }

    /// Turn a flat bus into a stacked one above bit 0. Works for both bit orders.
    pub fn stack(self) -> Self {
        assert!(!self.stacked, "already stacked");
        let flow = self.flow();
        let step = self
            .paths
            .get(1)
            .map_or(EAST, |p| add(p.pos, neg(self.paths[0].pos)));
        let home = (-step.0.signum(), 0, -step.2.signum());
        let mut bus = Self {
            paths: Vec::new(),
            stacked: true,
        };
        for (b, path) in self.paths.into_iter().enumerate() {
            let walk = BIT_PITCH * b as i32;
            let one = Bus {
                paths: vec![path],
                stacked: false,
            }
            .lift(walk)
            .ahead(2);
            let path = one.paths.into_iter().next().expect("one lane");
            bus.paths.push(path.turn(home).ahead(walk).turn(flow));
        }
        bus.ahead(1).align()
    }

    /// Turn a stacked bus into a flat one at the level of bit 0, bit 0 straight ahead. With
    /// `mirrored`, bit 0 becomes the rightmost lane instead of the leftmost.
    pub fn unstack(self, mirrored: bool) -> Self {
        assert!(self.stacked, "already flat");
        let flow = self.flow();
        let away = if mirrored {
            neg(right_of(flow))
        } else {
            right_of(flow)
        };
        let mut bus = Self {
            paths: Vec::new(),
            stacked: false,
        };
        for (b, path) in self.paths.into_iter().enumerate() {
            let walk = BIT_PITCH * b as i32;
            let path = path.ahead(1).turn(away).ahead(walk).turn(flow);
            let one = Bus {
                paths: vec![path],
                stacked: false,
            }
            .ahead(1)
            .sink(walk);
            bus.paths.extend(one.paths);
        }
        bus.ahead(1).align()
    }

    /// As [`Bus::unstack`], but up to the level of the highest bit. Slab towers are five times as
    /// fast as the torch ladders on the way down.
    pub fn unstack_up(self, mirrored: bool) -> Self {
        assert!(self.stacked, "already flat");
        let flow = self.flow();
        let away = if mirrored {
            neg(right_of(flow))
        } else {
            right_of(flow)
        };
        let top = BIT_PITCH * (self.paths.len() as i32 - 1);
        let mut bus = Self {
            paths: Vec::new(),
            stacked: false,
        };
        for (b, path) in self.paths.into_iter().enumerate() {
            let walk = BIT_PITCH * b as i32;
            let path = path.ahead(1).turn(away).ahead(walk).turn(flow).ahead(1);
            let one = Bus {
                paths: vec![path],
                stacked: false,
            }
            .lift(top - walk);
            bus.paths.extend(one.paths);
        }
        bus.ahead(1).align()
    }

    /// Invert one bit.
    pub fn invert(self, bit: usize) -> Self {
        self.each(|b, p| if b == bit { p.invert() } else { p.ahead(2) })
    }

    /// The least delay all bits can share, in game ticks.
    pub fn min_delay(&self) -> Result<u32, String> {
        self.paths
            .iter()
            .map(Path::min_delay)
            .try_fold(0, |a, d| Ok(a.max(d?)))
    }

    /// Place every bit with the same delay: `delay`, or the least possible.
    pub fn build(&self, tile: &mut BuiltTile, delay: Option<u32>) -> Result<u32, String> {
        let delay = delay.map_or_else(|| self.min_delay(), Ok)?;
        self.paths.iter().try_for_each(|p| p.build(tile, delay))?;
        Ok(delay)
    }

    fn starts(&self) -> Vec<P3> {
        self.paths
            .iter()
            .map(|p| match p.pieces[0] {
                Piece::Wire(p, _) => p,
                Piece::Ladder { block, .. } | Piece::Not { block, .. } => block,
            })
            .collect()
    }

    /// The bus as a tile of its own with ports `in` and `out`.
    pub fn into_tile(self, name: &str, delay: Option<u32>) -> Result<BuiltTile, String> {
        let mut tile = BuiltTile::new(name);
        let delay = self.build(&mut tile, delay)?;
        tile.inputs.insert("in".into(), self.starts());
        tile.outputs
            .insert("out".into(), self.paths.iter().map(Path::pos).collect());
        Ok(tile.finish(delay))
    }
}

/// A 32-bit (or narrower) straight run.
pub fn straight(width: usize, length: i32) -> Result<BuiltTile, String> {
    Bus::flat((0, 1, 0), EAST, width)
        .ahead(length - 1)
        .into_tile("bus_straight", None)
}

/// A 90° corner with three blocks of lead on both sides.
pub fn corner(width: usize, left: bool) -> Result<BuiltTile, String> {
    let bus = Bus::flat((0, 1, 0), EAST, width).ahead(6);
    let bus = if left {
        bus.turn_left()
    } else {
        bus.turn_right()
    };
    bus.ahead(6).into_tile(
        if left {
            "bus_corner_left"
        } else {
            "bus_corner_right"
        },
        None,
    )
}

/// Flat to stacked, then back to flat, with the bit order of each side given.
pub fn twist(width: usize, mirrored_in: bool, mirrored_out: bool) -> Result<BuiltTile, String> {
    let start = (0, 1, 0);
    let bus = if mirrored_in {
        Bus::flat_mirrored(start, EAST, width)
    } else {
        Bus::flat(start, EAST, width)
    };
    bus.stack()
        .unstack_up(mirrored_out)
        .ahead(1)
        .into_tile("bus_twist", None)
}

/// A vertical move of `height` blocks, up if positive.
pub fn elevator(width: usize, height: i32) -> Result<BuiltTile, String> {
    let bus = Bus::flat((0, 1 + (-height).max(0), 0), EAST, width);
    let bus = if height > 0 {
        bus.lift(height)
    } else {
        bus.sink(-height)
    };
    bus.ahead(2)
        .into_tile(if height > 0 { "bus_lift" } else { "bus_sink" }, None)
}

// --- Control lines across a bus ------------------------------------------------------------
//
// Multiplexers and latches need one control signal at every bit in the same tick. A trunk of
// dust runs across all lanes; the taps near its start wait longer than those near its end. The
// trunk passes two blocks under (or over) the lanes, and each tap steps back up (or down) to
// lane level through two solid blocks, so the control arrives at full strength.

/// Where the lanes start along the bit axis, seen from the control pins.
const ROOT_Z: i32 = -3;
/// Lane level of the first input layer; the second lies [`BIT_PITCH`] above.
const LOW: i32 = 3;
const HIGH: i32 = LOW + BIT_PITCH;
/// Trunk levels serving those two layers.
const UNDER: i32 = LOW - 2;
const OVER: i32 = HIGH + 2;
/// Blocks between a trunk and the lane cell its taps reach.
const TAP_REACH: i32 = 4;

/// Dust from the root along +z to the last tap. Returns each tap's distance in repeaters.
fn trunk(tile: &mut BuiltTile, x: i32, y: i32, taps: &[i32]) -> Vec<u32> {
    let end = *taps.last().expect("a trunk without taps");
    let (mut z, mut hops) = (ROOT_Z, 0);
    let mut out = Vec::new();
    while z <= end {
        let mut stop = z + MAX_DUST_RUN;
        if stop > end {
            stop = end + 1;
        } else {
            while taps.contains(&stop) {
                stop -= 1;
            }
        }
        for c in z..stop {
            tile.dust((x, y, c), CONTROL);
            if taps.contains(&c) {
                out.push(hops);
            }
        }
        if stop <= end {
            tile.repeater((x, y, stop), SOUTH, 1, CONTROL);
        }
        z = stop + 1;
        hops += 1;
    }
    out
}

/// A trunk and its equalised taps. Each tap powers a dust cell `TAP_REACH` blocks after the
/// trunk, two levels above it (`rise` = 1) or below it (`rise` = −1). Returns the delay.
fn control(tile: &mut BuiltTile, x: i32, y: i32, rise: i32, taps: &[i32]) -> u32 {
    let hops = trunk(tile, x, y, taps);
    let most = *hops.iter().max().expect("no taps");
    let r = scale(UP, rise);
    for (&z, &h) in taps.iter().zip(&hops) {
        let wait = most - h + 2;
        let first = (wait - 1).min(MAX_SETTING);
        let at = |dx: i32, dy: i32| add((x + dx, y, z), scale(r, dy));
        if rise > 0 {
            tile.repeater(at(1, 0), EAST, first as u8, CONTROL);
            tile.dust(at(2, 1), CONTROL);
            tile.repeater(at(3, 1), EAST, (wait - first) as u8, CONTROL);
            tile.dust(at(4, 2), CONTROL);
        } else {
            tile.repeater(at(1, 0), EAST, first as u8, CONTROL);
            tile.set(at(2, 0), CONTROL);
            tile.dust(at(2, 1), CONTROL);
            tile.repeater(at(3, 1), EAST, (wait - first) as u8, CONTROL);
            tile.set(at(4, 1), CONTROL);
            tile.dust(at(4, 2), CONTROL);
        }
    }
    2 * (most + 2)
}

/// How a control pin acts on a trunk.
#[derive(Clone, Copy, PartialEq)]
enum Sense {
    True,
    Not,
}

/// A control pin and the slab tower that brings it to the roots of several trunks at `x`.
/// `side` is the direction from the trunk to the tower. Returns the pin.
fn riser(tile: &mut BuiltTile, x: i32, side: P3, trunks: &[(i32, Sense)]) -> P3 {
    let cell = |d: i32, y: i32| add((x, y, ROOT_Z), scale(side, d));
    let top = trunks.iter().map(|t| t.0).max().expect("no trunks");
    // The pin powers the lowest dust through the block below it. A repeater beside the dust
    // would bend it, and bent dust does not point at the inverter next to it.
    let pin = add(cell(3, UNDER - 1), NORTH);
    tile.repeater(pin, SOUTH, 1, CONTROL);
    tile.dust(cell(3, UNDER), CONTROL);
    for y in UNDER + 1..=top {
        tile.dust(cell(if (y - UNDER) % 2 == 0 { 3 } else { 4 }, y), SLAB);
    }
    for &(y, sense) in trunks {
        match sense {
            Sense::True => {
                tile.dust(cell(2, y), GLASS);
                tile.repeater(cell(1, y), neg(side), 1, GLASS);
            }
            Sense::Not => {
                tile.set(cell(2, y), CONTROL);
                tile.wall_torch(cell(1, y), neg(side), true);
            }
        }
    }
    pin
}

/// One pair of gated lanes per bit, joined: `out = low & !kill_low | high & !kill_high`.
/// `y` is the height of the pair. Lanes start at x = 0, the joined dust is at x = 6.
fn gated_pair(tile: &mut BuiltTile, y: i32, width: usize, with_high: bool) -> u32 {
    let lanes = || (0..width as i32).map(|b| BIT_PITCH * b);
    // One tap sits between two lanes and serves both.
    let taps: Vec<i32> = (0..width.div_ceil(2) as i32).map(|k| 4 * k + 1).collect();
    let (trunk_x, gate_x) = (1, 1 + TAP_REACH);
    let mut delay = control(tile, trunk_x, y + UNDER, 1, &taps);
    if with_high {
        delay = delay.max(control(tile, trunk_x, y + OVER, -1, &taps));
    }
    for &z in &taps {
        // Solid caps keep the tap's inner dust from joining the lanes one level away.
        tile.set((trunk_x + 2, y + LOW, z), CONTROL);
    }
    for z in lanes() {
        for x in 0..gate_x {
            tile.dust((x, y + LOW, z), LANE);
            if with_high {
                tile.dust((x, y + HIGH, z), LANE);
            }
        }
        tile.subtractor((gate_x, y + LOW, z), EAST, LANE);
        tile.set((gate_x + 1, y + LOW, z), MERGE);
        tile.dust((gate_x + 1, y + LOW + 1, z), MERGE);
        if with_high {
            tile.set((trunk_x + 2, y + OVER - 1, z), CONTROL);
            tile.subtractor((gate_x, y + HIGH, z), EAST, LANE);
            tile.set((gate_x + 1, y + HIGH, z), MERGE);
        }
    }
    delay
}

fn row(width: usize, x: i32, y: i32) -> Vec<P3> {
    (0..width as i32).map(|b| (x, y, BIT_PITCH * b)).collect()
}

/// Latency and control delay of the selecting tiles, in game ticks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControlTiming {
    pub data_gt: u32,
    /// From the control pin to the outputs.
    pub control_gt: u32,
}

/// `out = in & !kill`.
pub fn gate(width: usize) -> (BuiltTile, ControlTiming) {
    let mut t = BuiltTile::new("bus_gate");
    let spread = gated_pair(&mut t, 0, width, false);
    let kill = riser(&mut t, 1, WEST, &[(UNDER, Sense::True)]);
    row(width, 7, LOW + 1)
        .into_iter()
        .for_each(|p| t.repeater(p, EAST, 1, MERGE));
    t.inputs.insert("in".into(), row(width, 0, LOW));
    t.inputs.insert("kill".into(), vec![kill]);
    t.outputs.insert("out".into(), row(width, 7, LOW + 1));
    (
        t.finish(4),
        ControlTiming {
            data_gt: 4,
            control_gt: 4 + spread + 4,
        },
    )
}

/// `out = sel ? b : a`.
pub fn mux2(width: usize) -> (BuiltTile, ControlTiming) {
    let mut t = BuiltTile::new("bus_mux2");
    let spread = gated_pair(&mut t, 0, width, true);
    let sel = riser(&mut t, 1, WEST, &[(UNDER, Sense::True), (OVER, Sense::Not)]);
    row(width, 7, LOW + 1)
        .into_iter()
        .for_each(|p| t.repeater(p, EAST, 1, MERGE));
    t.inputs.insert("a".into(), row(width, 0, LOW));
    t.inputs.insert("b".into(), row(width, 0, HIGH));
    t.inputs.insert("sel".into(), vec![sel]);
    t.outputs.insert("out".into(), row(width, 7, LOW + 1));
    (
        t.finish(4),
        ControlTiming {
            data_gt: 4,
            control_gt: 4 + spread + 4,
        },
    )
}

/// `out = [a, b, c, d][sel]`.
pub fn mux4(width: usize) -> (BuiltTile, ControlTiming) {
    const FLOOR: i32 = 8;
    use Sense::{Not, True};
    let mut t = BuiltTile::new("bus_mux4");
    let spread = gated_pair(&mut t, 0, width, true).max(gated_pair(&mut t, FLOOR, width, true));
    // Every line is killed unless both select bits match its number.
    let lines = [UNDER, OVER, FLOOR + UNDER, FLOOR + OVER];
    let sense = |i: usize, bit: usize| if i >> bit & 1 == 1 { Not } else { True };
    let by = |bit: usize| {
        lines
            .iter()
            .enumerate()
            .map(|(i, &y)| (y, sense(i, bit)))
            .collect::<Vec<_>>()
    };
    let s0 = riser(&mut t, 1, WEST, &by(0));
    let s1 = riser(&mut t, 1, EAST, &by(1));
    let (low, high) = (LOW + 1, FLOOR + LOW + 1);
    for z in (0..width as i32).map(|b| BIT_PITCH * b) {
        for i in 0..6 {
            t.dust((7 + i, low, z), LANE);
            t.dust((7 + i, high - 1 - i, z), LANE);
        }
        t.repeater((13, low, z), EAST, 1, LANE);
        t.set((14, low, z), MERGE);
        t.dust((14, low + 1, z), MERGE);
        t.repeater((13, low + 2, z), EAST, 1, GLASS);
        t.set((14, low + 2, z), MERGE);
        t.repeater((15, low + 1, z), EAST, 1, MERGE);
    }
    for (i, name) in ["a", "b", "c", "d"].into_iter().enumerate() {
        let y = [LOW, HIGH, FLOOR + LOW, FLOOR + HIGH][i];
        t.inputs.insert(name.into(), row(width, 0, y));
    }
    t.inputs.insert("sel".into(), vec![s0, s1]);
    t.outputs.insert("out".into(), row(width, 15, low + 1));
    (
        t.finish(6),
        ControlTiming {
            data_gt: 6,
            control_gt: 4 + spread + 6,
        },
    )
}

/// A transparent latch: `out` follows `in` while `en` is high and holds while it is low.
///
/// Each bit is one side-locked repeater. Locks need three free blocks beside the repeater, so
/// odd bits climb two levels first and come back down behind it.
pub fn latch(width: usize) -> (BuiltTile, ControlTiming) {
    let mut t = BuiltTile::new("bus_latch");
    let (trunk_x, latch_x) = (3, 3 + TAP_REACH);
    let end = BIT_PITCH * (width as i32 - 1);
    // A tap lies in the middle between two latches of its layer and locks both.
    let taps = |first: i32| (first..=end + 2).step_by(8).collect::<Vec<i32>>();
    let (low, high) = (taps(2), taps(4));
    let mut spread = control(&mut t, trunk_x, UNDER, 1, &low);
    let mut trunks = vec![(UNDER, Sense::Not)];
    if width > 1 {
        spread = spread.max(control(&mut t, trunk_x, OVER, -1, &high));
        trunks.push((OVER, Sense::Not));
    }
    let en = riser(&mut t, trunk_x, WEST, &trunks);
    for (y, taps) in [(LOW, &low), (HIGH, &high)] {
        for &z in taps.iter().filter(|_| y == LOW || width > 1) {
            t.repeater((latch_x, y, z - 1), NORTH, 1, GLASS);
            if z + 2 <= end {
                t.repeater((latch_x, y, z + 1), SOUTH, 1, GLASS);
            }
        }
    }
    for b in 0..width as i32 {
        let z = BIT_PITCH * b;
        let up = b % 2;
        t.dust((0, LOW, z), LANE);
        t.dust((1, LOW + up, z), LANE);
        for x in 2..latch_x {
            t.dust((x, LOW + 2 * up, z), LANE);
        }
        t.repeater((latch_x, LOW + 2 * up, z), EAST, 1, MERGE);
        t.dust((latch_x + 1, LOW + 2 * up, z), LANE);
        t.dust((latch_x + 2, LOW + up, z), LANE);
        t.dust((latch_x + 3, LOW, z), LANE);
        t.repeater((latch_x + 4, LOW, z), EAST, 1, LANE);
    }
    t.inputs.insert("in".into(), row(width, 0, LOW));
    t.inputs.insert("en".into(), vec![en]);
    t.outputs.insert("out".into(), row(width, latch_x + 4, LOW));
    // Unlocking also waits for the lock repeater; then the latch and the output repeater.
    (
        t.finish(4),
        ControlTiming {
            data_gt: 4,
            control_gt: 4 + spread + 2 + 4,
        },
    )
}

/// One signal copied to every bit position in the same tick, for enables and strobes.
pub fn fanout(width: usize) -> BuiltTile {
    let mut t = BuiltTile::new("bus_fanout");
    let taps: Vec<i32> = (0..width as i32).map(|b| BIT_PITCH * b).collect();
    let hops = trunk(&mut t, 0, 1, &taps);
    let most = *hops.iter().max().expect("no taps");
    for (&z, &h) in taps.iter().zip(&hops) {
        let wait = most - h + 2;
        let first = (wait - 1).min(MAX_SETTING);
        t.repeater((1, 1, z), EAST, first as u8, CONTROL);
        t.repeater((2, 1, z), EAST, (wait - first) as u8, CONTROL);
    }
    t.inputs.insert("in".into(), vec![(0, 1, ROOT_Z)]);
    t.outputs.insert("out".into(), row(width, 2, 1));
    t.finish(2 * (most + 2))
}
