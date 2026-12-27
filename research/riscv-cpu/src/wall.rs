//! Stacked buses: 32 bits above each other, drawn once in the plane.
//!
//! Most component pins are stacked, so most of the machine is drawn here. A [`Wall`] is one line
//! in the x-z plane; bit `b` runs `2 b` above it. All bits have the same shape and therefore the
//! same delay.
//!
//! **Crossing.** Walls along x and along z must lie an odd number of levels apart. Where they
//! cross, the z lane passes through a solid block, driven by a repeater before it, and the x lane
//! has a repeater standing on that block. Neither can hear the other.
//!
//! **Steps.** A wall climbs or falls one level between two columns. The lower column stands on
//! glass, which lets the two dust cells see each other between the lanes; the upper one on stone.
//!
//! **Control.** A [`Tower`] carries one signal up a glass staircase beside a wall and reaches
//! every bit in the same tick. It drives the side of a comparator to force lanes to 0, the side
//! of a repeater to lock them, or the dust itself to force lanes to 1.

use std::collections::HashMap;
use std::ops::Range;

use crate::assembly::Assembly;
use crate::contract::{add, neg, scale, BuiltTile, GLASS, MAX_DUST_RUN, P3, UP};

const LANE: &str = "minecraft:light_blue_concrete";
/// The block a z lane passes through and an x repeater stands on.
const CROSSING: &str = "minecraft:smooth_stone";
const TOWER: &str = "minecraft:orange_concrete";

/// From a tower's pin to the cell it controls.
pub const TOWER_GT: u32 = 16;
/// The same for an inverted tower.
pub const INVERTED_GT: u32 = 18;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Want {
    /// Dust, or a repeater where the run gets long.
    Free,
    /// Something joins or leaves here.
    Dust,
    Repeater(u8),
    /// A comparator whose side input can force the lane to 0.
    Gate,
    /// A repeater locked from the side.
    Latch,
    /// The solid block of a crossing.
    Block,
    /// A solid block and the torch behind it, which inverts the lane.
    Not,
    Torch,
}

#[derive(Clone, Copy, Debug)]
struct Column {
    /// Dust level of bit 0, whether or not the wall has that bit.
    at: P3,
    /// The direction the signal arrives in.
    flow: P3,
    want: Want,
    /// Stands on glass, being the lower end of a step.
    low: bool,
}

/// One control signal at many bits of a wall.
#[derive(Clone, Debug)]
struct Tower {
    name: String,
    /// The wall column it acts on.
    at: P3,
    /// From the wall towards the tower, and along it.
    side: P3,
    along: P3,
    bits: Vec<i32>,
    /// The bit at whose level its staircase starts.
    foot: i32,
    inverted: bool,
}

/// A stacked bus, drawn like a turtle.
#[derive(Clone, Debug)]
pub struct Wall {
    name: String,
    bits: Range<i32>,
    columns: Vec<Column>,
    flow: P3,
    towers: Vec<Tower>,
    /// Columns that something other than a wall reads or feeds, by name.
    marks: Vec<(String, usize)>,
}

impl Wall {
    /// A wall whose bit 0 has its first dust at `start`. If it carries only some `bits`, `start`
    /// is still where bit 0 would be.
    pub fn new(name: &str, bits: Range<i32>, start: P3, flow: P3) -> Self {
        let first = Column {
            at: start,
            flow,
            want: Want::Free,
            low: false,
        };
        Self {
            name: name.to_string(),
            bits,
            columns: vec![first],
            flow,
            towers: Vec::new(),
            marks: Vec::new(),
        }
    }

    /// A wall that reads another one from the side. `start` is the cell next to that wall's dust.
    pub fn branch(name: &str, bits: Range<i32>, start: P3, flow: P3) -> Self {
        let mut wall = Self::new(name, bits, start, flow);
        wall.columns[0].want = Want::Repeater(1);
        wall
    }

    /// One step on: to the next column on the level, or one level up or down with it.
    pub(crate) fn advance(self, flow: P3, up: i32) -> Self {
        self.turn(flow).go(up, Want::Free)
    }

    pub fn pos(&self) -> P3 {
        self.columns[self.columns.len() - 1].at
    }

    pub fn flow(&self) -> P3 {
        self.flow
    }

    fn go(mut self, up: i32, want: Want) -> Self {
        let from = self.pos();
        let at = add(add(from, self.flow), scale(UP, up));
        let last = self.columns.len() - 1;
        self.columns[last].low |= up > 0;
        self.columns.push(Column {
            at,
            flow: self.flow,
            want,
            low: up < 0,
        });
        self
    }

    pub fn ahead(self, n: i32) -> Self {
        assert!(n >= 0, "{}: ahead {n} at {:?}", self.name, self.pos());
        (0..n).fold(self, |w, _| w.go(0, Want::Free))
    }

    /// Straight on until x (or z) has this value.
    pub fn to(self, x_or_z: i32) -> Self {
        let (p, f) = (self.pos(), self.flow);
        let n = if f.0 == 0 {
            (x_or_z - p.2) * f.2
        } else {
            (x_or_z - p.0) * f.0
        };
        self.ahead(n)
    }

    pub fn turn(mut self, flow: P3) -> Self {
        assert!(flow != neg(self.flow), "{}: turn back", self.name);
        self.flow = flow;
        self
    }

    /// One block ahead and one level up (+1) or down (−1).
    pub fn step(self, up: i32) -> Self {
        assert!(up.abs() == 1);
        self.go(up, Want::Free)
    }

    /// Turn a corner between the levels of x and z walls.
    pub fn bend(self, flow: P3, up: i32) -> Self {
        self.turn(flow).step(up).ahead(1)
    }

    /// Change level by `dy`, six in fourteen blocks, which is as far as dust goes.
    pub fn ramp(self, dy: i32) -> Self {
        (0..dy.abs()).fold(self.ahead(2), |w, i| {
            w.step(dy.signum()).ahead(if i % 6 == 5 { 3 } else { 1 })
        })
    }

    /// How many blocks long [`Wall::ramp`] is.
    pub fn ramp_length(dy: i32) -> i32 {
        let dy = dy.abs();
        2 + 2 * dy + dy / 6 * 2
    }

    /// Invert all lanes.
    pub fn invert(self) -> Self {
        self.go(0, Want::Repeater(1))
            .go(0, Want::Not)
            .go(0, Want::Torch)
            .ahead(1)
    }

    /// `n` blocks a repeater must not take, for a join or a branch.
    pub fn open(self, n: i32) -> Self {
        (0..n).fold(self, |w, _| w.go(0, Want::Dust))
    }

    /// One block of dust that something other than a wall reads or feeds. The delays of the parts
    /// before and behind it are listed as `WALL until NAME` and `WALL after NAME`.
    pub fn mark(self, name: &str) -> Self {
        let mut w = self.open(1);
        let last = w.columns.len() - 1;
        w.marks.push((name.to_string(), last));
        w
    }

    /// End with a repeater, as pins and joins need it.
    pub fn finish(mut self) -> Self {
        let last = self.columns.len() - 1;
        self.columns[last].want = Want::Repeater(1);
        self
    }

    fn tower(&mut self, name: &str, side: P3, bits: Vec<i32>, inverted: bool) {
        self.towers.push(Tower {
            name: name.to_string(),
            at: self.pos(),
            side,
            along: self.flow,
            bits,
            foot: 0,
            inverted,
        });
    }

    fn all(&self) -> Vec<i32> {
        self.bits.clone().collect()
    }

    /// `lane & !name`. The control becomes input port `name`. The tower stands on `side`.
    pub fn kill(self, name: &str, side: P3) -> Self {
        let bits = self.all();
        self.gate(name, side, bits, false)
    }

    /// `lane & name`.
    pub fn pass(self, name: &str, side: P3) -> Self {
        let bits = self.all();
        self.gate(name, side, bits, true)
    }

    /// Force some bits to 0 while `name` is high, or low if `inverted`.
    pub fn gate(self, name: &str, side: P3, bits: Vec<i32>, inverted: bool) -> Self {
        let mut w = self.go(0, Want::Repeater(1)).go(0, Want::Gate);
        w.tower(name, side, bits, inverted);
        w.ahead(1)
    }

    /// Several of [`Wall::gate`] at one place, each for its own bits. Their towers stand above each
    /// other and start at the lowest bit they serve.
    pub fn gates(self, side: P3, inverted: bool, controls: &[(String, Range<i32>)]) -> Self {
        let mut w = self.go(0, Want::Repeater(1)).go(0, Want::Gate);
        for (name, bits) in controls {
            w.tower(name, side, bits.clone().collect(), inverted);
            w.towers.last_mut().expect("just added").foot = bits.start;
        }
        w.ahead(1)
    }

    /// The gate of [`Wall::pass`] (`inverted`) or [`Wall::kill`] right behind a repeater that is
    /// already there.
    pub fn gated(self, name: &str, side: P3, inverted: bool) -> Self {
        let mut w = self.go(0, Want::Gate);
        let bits = w.all();
        w.tower(name, side, bits, inverted);
        w.ahead(1)
    }

    /// A branch that is nothing but the gate of [`Wall::pass`]. Its last block drives what follows. The
    /// tower's pin lies ahead.
    pub(crate) fn pass_only(self, name: &str, side: P3) -> Self {
        let mut w = self.go(0, Want::Gate);
        let bits = w.all();
        w.tower(name, side, bits, true);
        w.pin_ahead()
    }

    /// A latch, open while `name` is high.
    pub fn latch(self, name: &str, side: P3) -> Self {
        let mut w = self.ahead(1).go(0, Want::Latch);
        let bits = w.all();
        w.tower(name, side, bits, true);
        w.ahead(1)
    }

    /// Force some bits to 1 while `name` is high.
    pub fn force(self, name: &str, side: P3, bits: Vec<i32>) -> Self {
        let mut w = self.go(0, Want::Dust);
        w.tower(name, side, bits, false);
        w.ahead(1)
    }

    /// Put the tower added last on the other side of its column along the wall: its pin then lies
    /// downstream instead of upstream.
    pub fn pin_ahead(mut self) -> Self {
        let t = self.towers.last_mut().expect("no tower yet");
        t.along = neg(t.along);
        self
    }

    fn is_straight(&self, i: usize) -> bool {
        let c = &self.columns[i];
        let before = i == 0 || self.columns[i - 1].at.1 == c.at.1;
        let after = self.columns.get(i + 1).map_or(c.flow == self.flow, |n| {
            n.flow == c.flow && n.at.1 == c.at.1
        });
        before && after
    }

    /// Decide where the repeaters go.
    fn place_repeaters(&mut self) -> Result<(), Stuck> {
        let (mut run, mut candidate, mut i) = (0, None, 0);
        while i < self.columns.len() {
            let c = self.columns[i];
            if !matches!(c.want, Want::Free | Want::Dust) {
                if !self.is_straight(i) {
                    return Err(Stuck {
                        what: format!("{}: {:?} at a bend or step {:?}", self.name, c.want, c.at),
                        wall: self.name.clone(),
                        at: c.at,
                    });
                }
                (run, candidate) = (0, None);
                i += 1;
                continue;
            }
            run += 1;
            if run > MAX_DUST_RUN {
                let at: usize = candidate.ok_or_else(|| Stuck {
                    what: format!("{}: no place for a repeater before {:?}", self.name, c.at),
                    wall: self.name.clone(),
                    at: c.at,
                })?;
                self.columns[at].want = Want::Repeater(1);
                (run, candidate) = (0, None);
                i = at + 1;
                continue;
            }
            if c.want == Want::Free && self.is_straight(i) {
                candidate = Some(i);
            }
            i += 1;
        }
        Ok(())
    }

    /// Delay of a part of the wall.
    fn delay(&self, columns: Range<usize>) -> u32 {
        let of = |c: &Column| match c.want {
            Want::Repeater(d) => 2 * u32::from(d),
            Want::Gate | Want::Latch | Want::Torch => 2,
            _ => 0,
        };
        self.columns[columns].iter().map(of).sum()
    }

    /// The levels it fills at a column, supports included.
    fn levels(&self, i: usize) -> Range<i32> {
        let y = self.columns[i].at.1;
        y + 2 * self.bits.start - 1..y + 2 * self.bits.end
    }
}

/// Why walls cannot be built, and where.
#[derive(Clone, Debug)]
pub(crate) struct Stuck {
    pub what: String,
    pub wall: String,
    pub at: P3,
}

/// All walls of a machine. They have to be known together because they cross.
#[derive(Clone, Default)]
pub struct Walls {
    walls: Vec<Wall>,
}

impl Walls {
    pub fn add(&mut self, wall: Wall) {
        self.walls.push(wall);
    }

    /// Resolve joins, branches and crossings, place everything and add an input port for each
    /// tower. Returns the delay of every wall, of the part before a branch or behind a join as
    /// `WALL until BRANCH` and `WALL after JOIN`, and of the part from a tower on as `WALL after TOWER`.
    pub fn build(mut self, asm: &mut Assembly) -> Result<HashMap<String, u32>, String> {
        let delays = self.resolve().map_err(|e| e.what)?;
        self.place(asm)?;
        Ok(delays)
    }

    /// Everything [`Walls::build`] does before the first block is placed.
    pub(crate) fn resolve(&mut self) -> Result<HashMap<String, u32>, Stuck> {
        let mut index: HashMap<(i32, i32), Vec<(usize, usize)>> = HashMap::new();
        for (w, wall) in self.walls.iter().enumerate() {
            for (i, c) in wall.columns.iter().enumerate() {
                index.entry((c.at.0, c.at.2)).or_default().push((w, i));
            }
        }
        let overlap = |a: &Range<i32>, b: &Range<i32>| a.start < b.end && b.start < a.end;
        for ((x, z), here) in &index {
            for (k, &(v, i)) in here.iter().enumerate() {
                for &(w, j) in &here[k + 1..] {
                    if overlap(&self.walls[v].levels(i), &self.walls[w].levels(j)) {
                        self.cross((v, i), (w, j)).map_err(|e| Stuck {
                            what: format!("({x}, {z}): {e}"),
                            wall: self.walls[w].name.clone(),
                            at: self.walls[w].columns[j].at,
                        })?;
                    }
                }
            }
        }
        // Whatever a branch reads or a join feeds has to stay dust.
        let mut touched = Vec::new();
        for wall in &self.walls {
            let first = wall.columns[0];
            let last = wall.columns[wall.columns.len() - 1];
            if first.want == Want::Repeater(1) {
                let from = add(first.at, neg(first.flow));
                touched.push((from, wall.bits.clone(), format!("until {}", wall.name)));
            }
            let to = add(last.at, wall.flow);
            touched.push((to, wall.bits.clone(), format!("after {}", wall.name)));
        }
        // Wall, column and what meets it there.
        let mut parts = Vec::new();
        for (p, bits, what) in touched {
            let lanes = p.1 + 2 * bits.start - 1..p.1 + 2 * bits.end;
            for &(w, i) in index.get(&(p.0, p.2)).into_iter().flatten() {
                let wall = &mut self.walls[w];
                if !overlap(&wall.levels(i), &lanes) || (wall.columns[i].at.1 - p.1) % 2 != 0 {
                    continue;
                }
                match wall.columns[i].want {
                    Want::Free | Want::Dust => wall.columns[i].want = Want::Dust,
                    // The start of a branch, read by nobody else.
                    other => {
                        return Err(Stuck {
                            what: format!("{} meets {p:?} with {other:?}", wall.name),
                            wall: wall.name.clone(),
                            at: p,
                        })
                    }
                }
                parts.push((w, i, what.clone()));
            }
        }

        let mut delays = HashMap::new();
        for wall in &mut self.walls {
            wall.place_repeaters()?;
            let all = 0..wall.columns.len();
            delays.insert(wall.name.clone(), wall.delay(all.clone()));
            for (mark, at) in &wall.marks {
                let name = &wall.name;
                delays.insert(format!("{name} until {mark}"), wall.delay(0..*at));
                delays.insert(format!("{name} after {mark}"), wall.delay(*at..all.end));
            }
            for tower in &wall.towers {
                let at = wall.columns.iter().position(|c| c.at == tower.at);
                let rest = at.unwrap_or(0)..all.end;
                delays.insert(
                    format!("{} after {}", wall.name, tower.name),
                    wall.delay(rest),
                );
            }
        }
        for (w, i, what) in parts {
            let wall = &self.walls[w];
            let part = if what.starts_with("until") {
                0..i
            } else {
                i..wall.columns.len()
            };
            delays.insert(format!("{} {what}", wall.name), wall.delay(part));
        }
        Ok(delays)
    }

    fn place(&self, asm: &mut Assembly) -> Result<(), String> {
        for wall in &self.walls {
            place_wall(asm, wall);
        }
        for tower in self.walls.iter().flat_map(|w| &w.towers) {
            let pin = asm.claim(tower.name.clone(), |t| place_tower(t, tower));
            asm.contact(pin);
            for &b in &tower.bits {
                // The last tap repeater is where the tower meets the lane.
                asm.contact(add(add(tower.at, tower.side), scale(UP, 2 * b)));
            }
            let old = asm.tile.inputs.insert(tower.name.clone(), vec![pin]);
            if old.is_some() {
                return Err(format!("two towers called {}", tower.name));
            }
        }
        Ok(())
    }

    fn cross(&mut self, a: (usize, usize), b: (usize, usize)) -> Result<(), String> {
        let along_x = |w: &Wall, i: usize| w.columns[i].flow.0 != 0;
        let (x, z) = if along_x(&self.walls[a.0], a.1) {
            (a, b)
        } else {
            (b, a)
        };
        let names = format!("{} and {}", self.walls[x.0].name, self.walls[z.0].name);
        let (cx, cz) = (self.walls[x.0].columns[x.1], self.walls[z.0].columns[z.1]);
        if cx.flow.0 == 0 || cz.flow.0 != 0 {
            return Err(format!("{names} run into each other"));
        }
        if (cx.at.1 - cz.at.1) % 2 == 0 {
            return Err(format!("{names} cross on the same level"));
        }
        let mut need = |(w, i): (usize, usize), want: Want| -> Result<(), String> {
            let wall = &mut self.walls[w];
            if !wall.is_straight(i) {
                return Err(format!("{names} cross at a bend or step of {}", wall.name));
            }
            let c = &mut wall.columns[i];
            match c.want {
                Want::Free => c.want = want,
                Want::Repeater(_) if matches!(want, Want::Repeater(_)) => {}
                // Walls two apart: the block between them already repeats the signal.
                Want::Block if matches!(want, Want::Repeater(_)) => {}
                other => return Err(format!("{names} cross at a {other:?} of {}", wall.name)),
            }
            Ok(())
        };
        need(x, Want::Repeater(1))?;
        need(z, Want::Block)?;
        let before =
            z.1.checked_sub(1)
                .ok_or(format!("{names} cross at an end"))?;
        need((z.0, before), Want::Repeater(1))
    }
}

fn place_wall(asm: &mut Assembly, wall: &Wall) {
    for b in wall.bits.clone() {
        let lift = scale(UP, 2 * b);
        asm.claim(format!("{}[{b}]", wall.name), |t| {
            for (i, c) in wall.columns.iter().enumerate() {
                let p = add(c.at, lift);
                let support = if c.low { GLASS } else { LANE };
                let acts = wall
                    .towers
                    .iter()
                    .any(|t| t.at == c.at && t.bits.contains(&b));
                match c.want {
                    Want::Free | Want::Dust => t.dust(p, support),
                    Want::Repeater(d) => t.repeater(p, c.flow, d, CROSSING),
                    Want::Gate if acts => t.subtractor(p, c.flow, support),
                    Want::Gate | Want::Latch => t.repeater(p, c.flow, 1, support),
                    Want::Block | Want::Not => {
                        debug_assert!(matches!(wall.columns[i - 1].want, Want::Repeater(_)));
                        t.set(p, CROSSING);
                    }
                    Want::Torch => t.wall_torch(p, c.flow, true),
                }
            }
        });
        let ends = [wall.columns[0].at, wall.pos()];
        ends.iter().for_each(|&p| asm.contact(add(p, lift)));
    }
}

/// Lay out a tower and return its pin.
///
/// The staircase alternates between two columns and hands bit `b` its signal at the first. Every
/// sixth bit the signal passes a repeater behind the staircase. Two repeaters per tap make up
/// for the ones the lower bits have not passed, so all bits switch together.
fn place_tower(t: &mut BuiltTile, tower: &Tower) -> P3 {
    let base = add(tower.at, scale(tower.side, 3));
    let cell = |u: i32, v: i32, y: i32| {
        let flat = add(scale(tower.side, u), scale(tower.along, v));
        add(add(base, flat), scale(UP, y))
    };
    let inward = neg(tower.side);
    let top = *tower.bits.iter().max().expect("a tower without taps");
    for b in tower.foot..=top {
        let (y, rung) = (2 * b, b - tower.foot);
        if rung % 6 == 0 && rung > 0 {
            t.repeater(cell(1, 0, y - 2), tower.side, 1, GLASS);
            for (u, v, h) in [(2, 0, -2), (2, 1, -1), (1, 1, 0), (0, 1, 0)] {
                t.dust(cell(u, v, y + h), GLASS);
            }
        } else {
            t.dust(cell(0, -1, y - 1), GLASS);
        }
        t.dust(cell(0, 0, y), GLASS);
        if tower.bits.contains(&b) {
            let delay = 7 - (rung / 6) as u8;
            let first = (delay - 1).min(4);
            t.repeater(cell(-1, 0, y), inward, first, GLASS);
            t.repeater(cell(-2, 0, y), inward, delay - first, GLASS);
        }
    }
    let foot = 2 * tower.foot - 1;
    if tower.inverted {
        t.set(cell(0, -3, foot), TOWER);
        t.wall_torch(cell(0, -2, foot), tower.along, true);
        t.repeater(cell(0, -4, foot), tower.along, 1, TOWER);
        cell(0, -4, foot)
    } else {
        t.repeater(cell(0, -2, foot), tower.along, 1, TOWER);
        cell(0, -2, foot)
    }
}
