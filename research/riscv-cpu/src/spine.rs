//! Routes whole buses: a [`Wall`] of 32 bits is searched for as one object in three dimensions.
//!
//! The search walks columns of the x-z plane at the level of bit 0. It may turn, step one level up
//! or down, and pass through other walls where both run straight and lie an odd number of levels
//! apart. Every bus is a tree: later branches start anywhere on what is already there, so a word
//! that several parts need runs through the machine once.
//!
//! Like [`crate::route`] it negotiates. A wall may displace another one, which is then routed
//! again, and every displacement makes the place dearer. [`Walls::resolve`] has the last word on
//! crossings and repeaters; what it refuses is made dearer too.

use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::{BinaryHeap, VecDeque};
use std::ops::Range;

use crate::contract::{
    add, diode_flow, neg, scale, BuiltTile, DOWN, EAST, NORTH, P3, SOUTH, UP, WEST,
};
use crate::hash::{Map, Set};
use crate::wall::{Wall, Walls};

const SIDES: [P3; 4] = [EAST, WEST, SOUTH, NORTH];
// Costs of one column, and on top of it. What a displacement adds to a place is small beside them, or
// the search would look everywhere else first.
const LEVEL: u32 = 10;
const STEP: u32 = 15;
const TURN: u32 = 20;
const CROSS: u32 = 20;
/// Running at a level at which walls of the other axis cannot be crossed.
const ODD: u32 = 10;
/// Taking the place of another net, and what every time adds to that.
const AGAIN: u32 = 15;
const DISPLACE: u32 = 20;
/// Columns in a row that cannot hold a repeater.
const MAX_ROUGH: u8 = 13;
/// How far a field grows for one question.
const EFFORT: usize = 0;
/// The same before a place is gone to.
const REFINE: usize = 1_000;
/// The way ahead counts this many times. It is known exactly, so there is little to be found by
/// looking around, except when other buses are in the way.
const HURRY: u32 = 3;
const VISITS: usize = 100_000;
/// The same where nothing but tiles is in the way.
const ALONE: usize = 20_000;
/// Columns in front of a pin that belong to its bus alone, and where the sides are not looked at.
const LEAD: i32 = 3;
/// The same for the pins of single wires.
const WIRE_LEAD: i32 = 5;
const RETRIES: usize = 6;
/// Columns before a sink that become dearer when it was shut in.
const KEEP: usize = 40;

/// Where a bus leaves or enters a tile: the column of its first or last block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct End {
    /// Level of bit 0, whether or not the port has it.
    pub at: P3,
    pub flow: P3,
    pub bits: Range<i32>,
}

/// A bus from one port to several, the widest first.
#[derive(Clone, Debug)]
pub struct BusNet {
    pub name: String,
    pub from: End,
    pub to: Vec<(String, End)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Free,
    Repeater,
    Block,
    Dust,
}

#[derive(Clone, Debug)]
struct Column {
    at: P3,
    flow: P3,
    kind: Kind,
}

/// One wall of a tree.
#[derive(Clone, Debug)]
struct Branch {
    /// `NET>SINK`.
    name: String,
    sink: usize,
    bits: Range<i32>,
    columns: Vec<Column>,
    /// The wall of the same tree it leaves, and at which column.
    parent: Option<(usize, usize)>,
    /// Its column, and net, branch and column of the wall crossed there.
    crossings: Vec<(usize, (usize, usize, usize))>,
}

impl Branch {
    fn straight(&self, i: usize) -> bool {
        let c = &self.columns[i];
        let before = i == 0 || self.columns[i - 1].at.1 == c.at.1;
        let after = self
            .columns
            .get(i + 1)
            .is_none_or(|n| n.flow == c.flow && n.at.1 == c.at.1);
        before && after
    }

    fn levels(&self, i: usize) -> (i32, i32) {
        levels(self.columns[i].at.1, &self.bits)
    }

    /// Columns from the source of the tree to each of its own.
    fn wall(&self) -> Wall {
        let first = &self.columns[0];
        let start = match self.parent {
            None => Wall::new(&self.name, self.bits.clone(), first.at, first.flow),
            Some(_) => Wall::branch(&self.name, self.bits.clone(), first.at, first.flow),
        };
        self.columns
            .windows(2)
            .fold(start, |w, c| w.advance(c[1].flow, c[1].at.1 - c[0].at.1))
            .finish()
    }
}

/// From the lowest support to the cell above the highest dust.
fn levels(y: i32, bits: &Range<i32>) -> (i32, i32) {
    (y - 1 + 2 * bits.start, y + 2 * bits.end - 1)
}

/// One bit for every cell.
struct Bits {
    words: usize,
    cells: Vec<u64>,
}

impl Bits {
    fn new(columns: usize, height: i32) -> Self {
        let words = height as usize / 64 + 1;
        Self {
            words,
            cells: vec![0; columns * words],
        }
    }

    fn set(&mut self, column: usize, y: i32) {
        self.cells[column * self.words + y as usize / 64] |= 1 << (y % 64);
    }

    fn unset(&mut self, column: usize, y: i32) {
        self.cells[column * self.words + y as usize / 64] &= !(1 << (y % 64));
    }

    /// Whether nothing is set from `lo` to `hi`.
    fn clear(&self, column: usize, lo: i32, hi: i32) -> bool {
        let (lo, hi) = (
            lo.max(0) as usize,
            hi.min(self.words as i32 * 64 - 1) as usize,
        );
        let base = column * self.words;
        (lo / 64..=hi / 64).all(|w| {
            let from = if w == lo / 64 {
                u64::MAX << (lo % 64)
            } else {
                u64::MAX
            };
            let to = if w == hi / 64 {
                u64::MAX >> (63 - hi % 64)
            } else {
                u64::MAX
            };
            self.cells[base + w] & from & to == 0
        })
    }
}

/// Where a wall of one height can stand if there are only tiles, for each axis. Legal places are
/// numbered one after the other, so that a [`Field`] has no entries for the others.
struct Space {
    height: i32,
    /// Bit `a` of a column: the lowest cell may be at `a`.
    legal: [Bits; 2],
    /// How many legal places come before each word.
    before: [Vec<u32>; 2],
    count: [usize; 2],
}

impl Space {
    /// The number of the place with the lowest cell at `a`, for a wall going to side `side`.
    fn place(&self, c: usize, a: i32, side: usize) -> Option<usize> {
        let axis = side / 2;
        let bits = &self.legal[axis];
        let w = c * bits.words + a as usize / 64;
        let bit = 1u64 << (a % 64);
        if bits.cells[w] & bit == 0 {
            return None;
        }
        let rank = self.before[axis][w] + (bits.cells[w] & (bit - 1)).count_ones();
        let first = side % 2 * self.count[axis] + axis * 2 * self.count[0];
        Some(first + rank as usize)
    }
}

/// Estimated sum, cost so far, position, side, place.
type Front = Reverse<(u32, u32, P3, u8, u32)>;
/// By column: net, branch and column of the walls there.
type Occupied = Map<(i32, i32), Vec<(usize, usize, usize)>>;
/// By column: whose it is, and between which levels.
type Reserved = Map<(i32, i32), Vec<(Owner, i32, i32)>>;
/// First column of a branch, its direction, what the way there costs, branch and column it leaves.
type Start = (P3, P3, u32, Option<(usize, usize)>);

/// What it costs to get from a place and direction to a sink if there were only tiles.
///
/// The search runs backwards from the sink towards the source and goes on where it stopped whenever
/// a place is asked for that it has not reached. So the answers are exact, and only what the walls
/// come near to is ever looked at.
struct Field {
    /// By place: twice the cost plus 2, and 1 more once it is final. 0 is unknown.
    cost: Vec<u32>,
    open: BinaryHeap<Front>,
    towards: P3,
    done: usize,
}

/// How a column was reached.
#[derive(Clone, Copy, Debug)]
struct Node {
    p: P3,
    side: u8,
    /// On the level, not by a step.
    level: bool,
    /// The next one has to go straight on.
    forced: bool,
    /// Columns before it, in a row, that cannot hold a repeater.
    rough: u8,
    /// The branches whose place the way to it takes.
    over: u64,
    cost: u32,
    before: u32,
    /// The straight piece it is on.
    piece: u32,
}

/// A straight piece of a path under search: where it starts, and the piece before it.
#[derive(Clone, Copy, Debug)]
struct Piece {
    from: P3,
    before: u32,
}

const NONE: u32 = u32::MAX;

/// A net, and which of its sinks; [`SOURCE`] for where it begins.
type Owner = (usize, usize);
const SOURCE: usize = usize::MAX;

struct Router<'a> {
    nets: &'a [BusNet],
    lo: P3,
    hi: P3,
    /// Any block; anything that carries a signal; the same beside a lane along x and along z.
    any: Bits,
    signal: Bits,
    /// Torches, which power a block above them.
    torch: Bits,
    beside_x: Bits,
    beside_z: Bits,
    /// Columns in front of pins, and whose they are.
    reserved: Reserved,
    occupied: Occupied,
    trees: Vec<Vec<Branch>>,
    /// What a column costs more, whoever takes it.
    history: Map<(i32, i32), u32>,
    /// How often each branch, by its bit, had to give way. It gets dearer every time, so that of
    /// several that want the same place one stays and the others find another way.
    fought: [u32; 64],
    /// Columns that `reserved`, `occupied` or `history` know, and those beside them.
    known: Vec<bool>,
    /// Columns that `reserved` knows.
    before_pin: Vec<bool>,
    spaces: Vec<Space>,
    /// By net and sink.
    fields: Map<Owner, RefCell<Field>>,
    /// How often a net was taken back because it shut one of its sinks in.
    again: Vec<usize>,
    /// In which order the sinks of each net are routed.
    order: Vec<Vec<usize>>,
    /// How many sinks the nets before each have.
    first: Vec<usize>,
}

/// What a wall meets in a column.
struct Cell {
    price: u32,
    /// The wall it can pass through.
    cross: Option<(usize, usize, usize)>,
    /// The branches whose place it or the way to it takes, a bit for each. A branch gives way as a
    /// whole, so it is paid for once.
    over: u64,
}

/// Whether column `q` touches the path that leads to it, somewhere else than at its end `p`.
/// `turns`: it is the first of a new piece.
fn meets_itself(
    pieces: &[Piece],
    piece: u32,
    p: P3,
    turns: bool,
    q: P3,
    bits: &Range<i32>,
) -> bool {
    // The piece it is on and the one before that lead up to it.
    let (mut to, mut k) = if turns {
        (p, piece)
    } else {
        (pieces[piece as usize].from, pieces[piece as usize].before)
    };
    let mut skip = true;
    let height = 2 * (bits.end - bits.start);
    while k != NONE {
        let Piece { from, before } = pieces[k as usize];
        if !skip {
            let (x0, x1) = (from.0.min(to.0), from.0.max(to.0));
            let (z0, z1) = (from.2.min(to.2), from.2.max(to.2));
            let off_x = (x0 - q.0).max(q.0 - x1).max(0);
            let off_z = (z0 - q.2).max(q.2 - z1).max(0);
            // The level it had where it passes nearest.
            let (long, done) = if x1 > x0 {
                (x1 - x0, (q.0.clamp(x0, x1) - from.0).abs())
            } else {
                (z1 - z0, (q.2.clamp(z0, z1) - from.2).abs())
            };
            let y = from.1 + (to.1 - from.1) * done / long.max(1);
            if off_x + off_z <= 1 && (y - q.1).abs() < height + 4 {
                return true;
            }
        }
        skip = false;
        to = from;
        k = before;
    }
    false
}

/// What a column at `p` along `d` costs more because walls across cannot pass through it.
fn odd(p: P3, d: P3) -> u32 {
    if (d.0 != 0) == (p.1.rem_euclid(2) == 1) {
        0
    } else {
        ODD
    }
}

/// The least a wall from `p` to `q` can cost.
fn least(p: P3, q: P3) -> u32 {
    let flat = ((p.0 - q.0).abs() + (p.2 - q.2).abs()) as u32;
    let up = (p.1 - q.1).unsigned_abs();
    (flat * LEVEL + up * STEP).max(up * (2 * LEVEL + STEP))
}

fn side_of(d: P3) -> usize {
    match d {
        EAST => 0,
        WEST => 1,
        SOUTH => 2,
        _ => 3,
    }
}

fn is_signal(block: &str) -> bool {
    [
        "redstone",
        "repeater",
        "comparator",
        "lever",
        "bulb",
        "observer",
        "button",
    ]
    .iter()
    .any(|s| block.contains(s))
}

impl<'a> Router<'a> {
    fn new(tile: &BuiltTile, nets: &'a [BusNet], pins: &[(P3, P3)], (lo, hi): (P3, P3)) -> Self {
        let columns = ((hi.0 - lo.0 + 3) * (hi.2 - lo.2 + 3)) as usize;
        let height = hi.1 - lo.1 + 3;
        let bits = || Bits::new(columns, height);
        let mut r = Self {
            nets,
            lo,
            hi,
            any: bits(),
            signal: bits(),
            torch: bits(),
            beside_x: bits(),
            beside_z: bits(),
            reserved: Map::default(),
            occupied: Map::default(),
            trees: vec![Vec::new(); nets.len()],
            history: Map::default(),
            fought: [0; 64],
            known: vec![false; columns],
            before_pin: vec![false; columns],
            spaces: Vec::new(),
            fields: Map::default(),
            again: vec![0; nets.len()],
            first: (0..nets.len())
                .map(|i| nets[..i].iter().map(|n| n.to.len()).sum())
                .collect(),
            order: nets.iter().map(|n| (0..n.to.len()).collect()).collect(),
        };
        let mut live = Map::<&str, (bool, Option<P3>)>::default();
        let mut powered: Set<P3> = Set::default();
        let across = (lo.0 - 2, i32::MIN, i32::MIN)..=(hi.0 + 2, i32::MAX, i32::MAX);
        for (&p, block) in tile.blocks.range(across.clone()) {
            let (signal, target) = *live.entry(block).or_insert_with(|| {
                let target = match block {
                    b if b.contains("torch") => Some(UP),
                    b if b.contains("lever") => Some(DOWN),
                    b => diode_flow(b),
                };
                (is_signal(block), target)
            });
            if let Some(d) = target {
                powered.insert(add(p, d));
            }
            if target == Some(UP) {
                if let Some(c) = r.column(p) {
                    r.torch.set(c, p.1 - r.lo.1 + 1);
                }
            }
            if signal {
                r.mark(p);
            } else if let Some(c) = r.column(p) {
                r.any.set(c, p.1 - r.lo.1 + 1);
            }
        }
        for p in powered {
            if tile.blocks.contains_key(&p) {
                r.mark(p);
            }
        }
        // Single wires need the cells before their pins, and no lane beside those. Under or over
        // the end of a bus only the cells themselves can be kept.
        let ends = nets
            .iter()
            .flat_map(|n| n.to.iter().map(|(_, e)| e).chain([&n.from]));
        let ends: Vec<P3> = ends.map(|e| e.at).collect();
        for &(pin, away) in pins {
            let near = |e: &P3| (e.0 - pin.0).abs() + (e.2 - pin.2).abs() <= 2;
            let shared = ends.iter().any(near);
            for n in 1..=if shared { LEAD } else { WIRE_LEAD } {
                let p = add(pin, scale(away, n));
                if !shared {
                    [add(p, DOWN), p, add(p, UP)]
                        .into_iter()
                        .for_each(|q| r.mark(q));
                    continue;
                }
                for q in [p, add(p, DOWN)] {
                    if let Some(c) = r.column(q) {
                        r.any.set(c, q.1 - r.lo.1 + 1);
                    }
                }
            }
        }
        // The last repeater of a bus may stand on what is there already, where a lever stood.
        for (_, end) in nets.iter().flat_map(|n| &n.to) {
            for b in end.bits.clone() {
                let p = add(end.at, (0, 2 * b - 1, 0));
                let y = p.1 - lo.1 + 1;
                if let Some(c) = r.column(p).filter(|&c| r.signal.clear(c, y, y)) {
                    r.any.unset(c, y);
                }
            }
        }
        for (i, net) in nets.iter().enumerate() {
            let ends = net.to.iter().enumerate();
            let ends = ends.map(|(s, (_, e))| (s, e, neg(e.flow)));
            for (s, end, away) in ends.chain([(SOURCE, &net.from, net.from.flow)]) {
                let (low, high) = levels(end.at.1, &end.bits);
                for n in 0..LEAD {
                    let p = add(end.at, scale(away, n));
                    r.reserved
                        .entry((p.0, p.2))
                        .or_default()
                        .push(((i, s), low, high));
                    r.know(p);
                    if let Some(c) = r.column((p.0, lo.1, p.2)) {
                        r.before_pin[c] = true;
                    }
                }
            }
        }
        for (_, end) in nets.iter().flat_map(|n| &n.to) {
            let height = 2 * (end.bits.end - end.bits.start);
            if !r.spaces.iter().any(|s| s.height == height) {
                let space = r.space(height);
                r.spaces.push(space);
            }
        }
        r
    }

    fn space(&self, height: i32) -> Space {
        let legal = [
            self.legal(&self.beside_x, height),
            self.legal(&self.beside_z, height),
        ];
        let mut count = [0; 2];
        let before = [0, 1].map(|axis| {
            let words = legal[axis].cells.iter();
            words
                .map(|w| {
                    let n = count[axis] as u32;
                    count[axis] += w.count_ones() as usize;
                    n
                })
                .collect()
        });
        Space {
            height,
            legal,
            before,
            count,
        }
    }

    fn legal(&self, beside: &Bits, height: i32) -> Bits {
        let words = beside.words;
        let mut out = Bits {
            words,
            cells: vec![0; beside.cells.len()],
        };
        let mut low = vec![0u64; words];
        let depth = (self.hi.2 - self.lo.2 + 3) as usize;
        let columns = out.cells.len() / words;
        // The highest place at which the wall ends inside, and the lowest.
        let most = self.hi.1 - self.lo.1 + 2 - height;
        for (c, row) in out.cells.chunks_mut(words).enumerate() {
            let rim = c < depth || c >= columns - depth || c % depth == 0 || c % depth == depth - 1;
            if rim || most < 1 {
                continue;
            }
            let at = |b: &Bits, w: usize| b.cells[c * words + w];
            // Whoever owns the column before a pin may have signals beside it.
            let own = self.before_pin[c];
            for (w, r) in row.iter_mut().enumerate() {
                let carry = if w > 0 {
                    at(&self.torch, w - 1) >> 63
                } else {
                    0
                };
                let below = at(&self.torch, w) << 1 | carry;
                let beside = if own { 0 } else { at(beside, w) };
                *r = at(&self.any, w) | beside | below;
            }
            // Spread every bit over the levels below it.
            let (mut done, all) = (1, height + 1);
            while done < all {
                let n = done.min(all - done) as usize;
                let (far, by) = (n / 64, n % 64);
                for (w, l) in low.iter_mut().enumerate().take(words) {
                    let get = |k: usize| row.get(k).copied().unwrap_or(0);
                    let high = if by == 0 {
                        0
                    } else {
                        get(w + far + 1) << (64 - by)
                    };
                    *l = get(w + far) >> by | high;
                }
                row.iter_mut().zip(&low).for_each(|(r, l)| *r |= l);
                done += n as i32;
            }
            for (w, r) in row.iter_mut().enumerate() {
                let inside = |b: i32| (1..=most).contains(&(w as i32 * 64 + b));
                let mask = (0..64).filter(|&b| inside(b)).fold(0u64, |m, b| m | 1 << b);
                *r = !*r & mask;
            }
        }
        out
    }

    fn column(&self, p: P3) -> Option<usize> {
        let (x, z) = (p.0 - self.lo.0 + 1, p.2 - self.lo.2 + 1);
        let (w, d) = (self.hi.0 - self.lo.0 + 3, self.hi.2 - self.lo.2 + 3);
        let inside = (0..w).contains(&x)
            && (0..d).contains(&z)
            && (self.lo.1 - 1..=self.hi.1 + 1).contains(&p.1);
        inside.then_some((x * d + z) as usize)
    }

    fn know(&mut self, p: P3) {
        for d in SIDES.into_iter().chain([(0, 0, 0)]) {
            let q = add(p, d);
            if let Some(c) = self.column((q.0, self.lo.1, q.2)) {
                self.known[c] = true;
            }
        }
    }

    fn mark(&mut self, p: P3) {
        let y = p.1 - self.lo.1 + 1;
        if let Some(c) = self.column(p) {
            self.any.set(c, y);
            self.signal.set(c, y);
        }
        for d in SIDES {
            if let Some(c) = self.column(add(p, d)) {
                if d.0 == 0 {
                    self.beside_x.set(c, y);
                } else {
                    self.beside_z.set(c, y);
                }
            }
        }
    }

    /// The number of the place of a wall to sink `s` of net `i` in column `p`, going to side `side`,
    /// if the tiles leave room for it. The columns before other sinks of the net are not free: a
    /// wall there would shut them for good.
    fn place(&self, (i, s): Owner, p: P3, side: usize, bits: &Range<i32>) -> Option<usize> {
        let (low, high) = levels(p.1, bits);
        let (x, z) = (p.0 - self.lo.0 + 1, p.2 - self.lo.2 + 1);
        let (w, d) = (self.hi.0 - self.lo.0 + 3, self.hi.2 - self.lo.2 + 3);
        let a = low - self.lo.1 + 1;
        let inside = (0..w).contains(&x) && (0..d).contains(&z);
        if !inside || a < 1 || high > self.hi.1 + 1 {
            return None;
        }
        let c = (x * d + z) as usize;
        let space = self.spaces.iter().find(|s| s.height == high - low)?;
        let place = space.place(c, a, side)?;
        if self.before_pin[c] {
            let owners = self.reserved.get(&(p.0, p.2)).into_iter().flatten();
            let mut mine = false;
            for &(j, l, h) in owners {
                let own = j == (i, s) || j == (i, SOURCE);
                mine |= own;
                if !own && l <= high && low <= h {
                    return None;
                }
            }
            let beside = if side < 2 {
                &self.beside_x
            } else {
                &self.beside_z
            };
            let b = high - self.lo.1 + 1;
            if !mine && !(beside.clear(c, a, b) && self.signal.clear(c, a, b)) {
                return None;
            }
        }
        Some(place)
    }

    /// What a wall to `owner` meets in column `p`, coming along `d`; `None` if it cannot be there.
    /// `over` are the branches that have given way already. `through`: it may pass through a wall here.
    fn look(
        &self,
        owner: Owner,
        p: P3,
        d: P3,
        bits: &Range<i32>,
        over: u64,
        through: bool,
    ) -> Option<Cell> {
        self.place(owner, p, side_of(d), bits)?;
        let i = owner.0;
        let mut cell = Cell {
            price: 0,
            cross: None,
            over,
        };
        if !self.known[self.column(p)?] {
            return Some(cell);
        }
        let (low, high) = levels(p.1, bits);
        cell.price = self.history.get(&(p.0, p.2)).copied().unwrap_or(0);
        let here = self.occupied.get(&(p.0, p.2)).into_iter().flatten();
        let mut met = 0u64;
        for &(j, b, k) in here {
            let wall = &self.trees[j][b];
            let (l, h) = wall.levels(k);
            if l > high || low > h {
                continue;
            }
            if through && cell.cross.is_none() && self.can_cross(wall, k, p, d) {
                cell.cross = Some((j, b, k));
                cell.price += CROSS;
            } else if j == i {
                return None;
            } else {
                met |= self.bit(j, b);
            }
        }
        for side in [(d.2, 0, d.0), (-d.2, 0, -d.0)] {
            let q = add(p, side);
            for &(j, b, k) in self.occupied.get(&(q.0, q.2)).into_iter().flatten() {
                let (l, h) = self.trees[j][b].levels(k);
                if l > high || low > h || cell.cross.is_some_and(|c| (c.0, c.1) == (j, b)) {
                    continue;
                }
                if j == i {
                    return None;
                }
                met |= self.bit(j, b);
            }
        }
        cell.price += self.price(met & !over);
        cell.over = met | over;
        Some(cell)
    }

    fn price(&self, mut branches: u64) -> u32 {
        let mut sum = 0;
        while branches != 0 {
            sum += DISPLACE + AGAIN * self.fought[branches.trailing_zeros() as usize];
            branches &= branches - 1;
        }
        sum
    }

    /// The bit for branch `b` of net `j` among those that give way.
    fn bit(&self, j: usize, b: usize) -> u64 {
        1 << (self.first[j] + self.trees[j][b].sink)
    }

    fn can_cross(&self, wall: &Branch, k: usize, p: P3, d: P3) -> bool {
        let c = &wall.columns[k];
        let apart = (c.at.1 - p.1) % 2 != 0;
        let across = (c.flow.0 == 0) != (d.0 == 0);
        if !apart || !across || k < 2 || k + 3 > wall.columns.len() || !wall.straight(k) {
            return false;
        }
        if c.flow.0 != 0 {
            return matches!(c.kind, Kind::Free | Kind::Repeater);
        }
        // The lane along z goes through a block and needs a repeater before it.
        c.kind == Kind::Free && wall.columns[k - 1].kind != Kind::Dust && wall.straight(k - 1)
    }

    /// Where a branch of net `i` may leave its tree: first column and what the way there costs.
    fn starts(&self, i: usize, bits: &Range<i32>) -> Vec<Start> {
        let net = &self.nets[i];
        if self.trees[i].is_empty() {
            return vec![(net.from.at, net.from.flow, 0, None)];
        }
        let mut before = Vec::new();
        let mut out = Vec::new();
        for (b, wall) in self.trees[i].iter().enumerate() {
            let way: u32 = wall.parent.map_or(0, |(q, k): (usize, usize)| {
                let base: u32 = before[q];
                base + k as u32
            });
            before.push(way);
            if wall.bits.start > bits.start || wall.bits.end < bits.end {
                continue;
            }
            for (k, c) in wall.columns.iter().enumerate() {
                if c.kind != Kind::Free || k + 1 == wall.columns.len() {
                    continue;
                }
                for side in [(c.flow.2, 0, c.flow.0), (-c.flow.2, 0, -c.flow.0)] {
                    // Half of what the signal has already travelled counts.
                    out.push((
                        add(c.at, side),
                        side,
                        (way + k as u32) * LEVEL / 2,
                        Some((b, k)),
                    ));
                }
            }
        }
        out
    }

    fn search(&self, i: usize, s: usize, most: usize) -> Result<Branch, String> {
        let net = &self.nets[i];
        let (sink, goal) = &net.to[s];
        let guess = |p: P3, d: P3| {
            self.far((i, s), p, side_of(d), EFFORT)
                .map(|far| far * HURRY)
        };
        let side = |d: P3| side_of(d) as u8;
        let (lo, size) = (self.lo, self.hi.2 - self.lo.2 + 1);
        let height = self.hi.1 - lo.1 + 1 + 2 * goal.bits.start;
        // A way that needs a repeater soon is no substitute for one that does not.
        let key = |p: P3, side: u8, level: bool, forced: bool, rough: u8| -> u64 {
            let y = (p.1 + 2 * goal.bits.start - lo.1) as u64;
            let at = ((p.0 - lo.0) as u64 * height as u64 + y) * size as u64 + (p.2 - lo.2) as u64;
            let state = u64::from(side) << 2 | u64::from(level) << 1 | u64::from(forced);
            at << 7 | u64::from(rough.div_ceil(2)) << 4 | state
        };
        let mut nodes: Vec<Node> = Vec::new();
        let mut pieces: Vec<Piece> = Vec::new();
        let mut best: Map<u64, u32> = Map::default();
        let mut origin: Map<P3, Option<(usize, usize)>> = Map::default();
        let mut heap = BinaryHeap::new();
        for (p, d, cost, parent) in self.starts(i, &goal.bits) {
            let Some(Cell { price, over, .. }) = self.look((i, s), p, d, &goal.bits, 0, false)
            else {
                continue;
            };
            let Some(far) = guess(p, d) else { continue };
            let forced = parent.is_some();
            let cost = cost + price;
            let least = best
                .entry(key(p, side(d), true, forced, 0))
                .or_insert(u32::MAX);
            if cost < *least {
                *least = cost;
                origin.insert(p, parent);
                pieces.push(Piece {
                    from: p,
                    before: NONE,
                });
                nodes.push(Node {
                    p,
                    side: side(d),
                    level: true,
                    forced,
                    rough: 0,
                    over,
                    cost,
                    before: NONE,
                    piece: pieces.len() as u32 - 1,
                });
                heap.push(Reverse((cost + far, nodes.len() as u32 - 1)));
            }
        }
        if heap.is_empty() {
            return Err(format!("{}>{sink}: no way out of the source", net.name));
        }
        let mut visits = 0;
        let mut nearest = (u32::MAX, (0, 0, 0));
        let mut end = None;
        while let Some(Reverse((sum, n))) = heap.pop() {
            let node = nodes[n as usize];
            // Where the field has not come yet, the guess was too low. Such places must not look
            // better than those it knows.
            let Some(far) = self.far((i, s), node.p, node.side as usize, REFINE) else {
                continue;
            };
            if node.cost + far * HURRY > sum {
                heap.push(Reverse((node.cost + far * HURRY, n)));
                continue;
            }
            let Node {
                p,
                side: way,
                level,
                forced,
                rough,
                over,
                cost,
                ..
            } = node;
            if best[&key(p, way, level, forced, rough)] < cost {
                continue;
            }
            let d = SIDES[way as usize];
            if p == goal.at && d == goal.flow && level {
                end = Some(n);
                break;
            }
            visits += 1;
            if visits > most {
                break;
            }
            nearest = nearest.min((guess(p, d).unwrap_or(u32::MAX), p));
            for e in SIDES {
                if e == neg(d) || forced && e != d {
                    continue;
                }
                // After a turn the wall also has the column straight ahead beside it.
                let mut turn = 0;
                if e != d {
                    if self.place((i, s), p, side_of(e), &goal.bits).is_none() {
                        continue;
                    }
                    let ahead = add(p, d);
                    let (low, high) = levels(p.1, &goal.bits);
                    let mut own = false;
                    let mut met = 0u64;
                    for w in self.occupied.get(&(ahead.0, ahead.2)).into_iter().flatten() {
                        let (l, h) = self.trees[w.0][w.1].levels(w.2);
                        if l <= high && low <= h {
                            own |= w.0 == i;
                            met |= self.bit(w.0, w.1);
                        }
                    }
                    if own {
                        continue;
                    }
                    turn += TURN + self.price(met & !over);
                }
                let straight = level && e == d;
                for up in [0, 1, -1] {
                    if up != 0 && (forced || !level) {
                        continue;
                    }
                    // Only a column between two on the same level can hold a repeater.
                    let rough = if straight && up == 0 { 0 } else { rough + 1 };
                    // After a step it takes two more columns to get to one. The search keeps only the
                    // cheapest way to a place, so that way must not end in a wall without repeaters.
                    let need = if up != 0 { 2 } else { u8::from(!straight) };
                    if rough + need > MAX_ROUGH {
                        continue;
                    }
                    let q = add(add(p, e), (0, up, 0));
                    let through = up == 0 && (e.0 != 0 || straight) && q != goal.at;
                    // Where it could pass through a wall it may also take that wall's place.
                    for through in [through, false] {
                        let Some(cell) = self.look((i, s), q, e, &goal.bits, over, through) else {
                            continue;
                        };
                        let cross = cell.cross.is_some();
                        let next = cost
                            + LEVEL
                            + cell.price
                            + if up == 0 { 0 } else { STEP }
                            + turn
                            + odd(q, e);
                        let state = key(q, side(e), up == 0, cross, rough);
                        let least = best.entry(state).or_insert(u32::MAX);
                        let itself = || meets_itself(&pieces, node.piece, p, e != d, q, &goal.bits);
                        if next < *least && !itself() {
                            let Some(far) = guess(q, e) else { break };
                            *least = next;
                            let piece = if e == d {
                                node.piece
                            } else {
                                pieces.push(Piece {
                                    from: p,
                                    before: node.piece,
                                });
                                pieces.len() as u32 - 1
                            };
                            nodes.push(Node {
                                p: q,
                                side: side(e),
                                level: up == 0,
                                forced: cross,
                                rough,
                                over: cell.over,
                                cost: next,
                                before: n,
                                piece,
                            });
                            heap.push(Reverse((next + far, nodes.len() as u32 - 1)));
                        }
                        if !cross {
                            break;
                        }
                    }
                }
            }
        }
        let Some(mut n) = end else {
            return Err(format!(
                "{}>{sink}: no way from {:?} to {:?}, came as far as {:?} in {visits} steps",
                net.name, net.from.at, goal.at, nearest.1
            ));
        };
        let (mut columns, mut passes) = (Vec::new(), Vec::new());
        while n != NONE {
            let node = nodes[n as usize];
            columns.push(Column {
                at: node.p,
                flow: SIDES[node.side as usize],
                kind: Kind::Free,
            });
            passes.push(node.forced);
            n = node.before;
        }
        columns.reverse();
        passes.reverse();
        let parent = origin[&columns[0].at];
        let mut branch = Branch {
            name: format!("{}>{sink}", net.name),
            sink: s,
            bits: goal.bits.clone(),
            columns,
            parent,
            crossings: Vec::new(),
        };
        for k in (1..passes.len()).filter(|&k| passes[k]) {
            let c = &branch.columns[k];
            let cell = self.look((i, s), c.at, c.flow, &branch.bits, 0, true);
            if let Some(w) = cell.and_then(|c| c.cross) {
                branch.crossings.push((k, w));
            }
        }
        Ok(branch)
    }

    /// The field of a sink, with nothing looked at.
    fn field(&self, owner: Owner) -> Field {
        let net = &self.nets[owner.0];
        let goal = &net.to[owner.1].1;
        let height = 2 * (goal.bits.end - goal.bits.start);
        let places = self.spaces.iter().find(|s| s.height == height);
        let places = places.map_or(0, |s| 2 * (s.count[0] + s.count[1]));
        let mut field = Field {
            cost: vec![0; places],
            open: BinaryHeap::new(),
            towards: net.from.at,
            done: 0,
        };
        let side = side_of(goal.flow);
        if let Some(k) = self.place(owner, goal.at, side, &goal.bits) {
            field.cost[k] = 2;
            field
                .open
                .push(Reverse((0, 0, goal.at, side as u8, k as u32)));
        }
        field
    }

    /// What it costs to the sink from `p`, going to side `side`, by its field. If that takes more
    /// than `effort` further places to find out, the least it can be. `None` if there is no way.
    fn far(&self, owner: Owner, p: P3, side: usize, effort: usize) -> Option<u32> {
        let (asked_at, mut looked) = (p, 0);
        let bits = &self.nets[owner.0].to[owner.1].1.bits;
        let asked = self.place(owner, p, side, bits)?;
        let mut field = self.fields[&owner].borrow_mut();
        let field = &mut *field;
        loop {
            let known = field.cost[asked];
            if known & 1 == 1 {
                return Some(known / 2 - 1);
            }
            // Whatever is not final yet is at least as far as the border of what is.
            let &Reverse((border, ..)) = field.open.peek()?;
            if looked == effort {
                let goal = self.nets[owner.0].to[owner.1].1.at;
                let by_border = border.saturating_sub(least(asked_at, field.towards));
                return Some(by_border.max(least(asked_at, goal)));
            }
            let Reverse((_, now, p, side, at)) = field.open.pop()?;
            looked += 1;
            let at = at as usize;
            if field.cost[at] != 2 * now + 2 {
                continue;
            }
            field.cost[at] += 1;
            field.done += 1;
            let side = side as usize;
            let d = SIDES[side];
            // One column back on the level, or two with a step between the first of them.
            let one = add(p, neg(d));
            let Some(_) = self.place(owner, one, side, bits) else {
                continue;
            };
            let two = |up: i32| add(one, add(neg(d), (0, up, 0)));
            let step = 2 * LEVEL + STEP;
            let last = odd(p, d);
            let moves = [
                (one, LEVEL + last),
                (two(1), step + last + odd(one, d)),
                (two(-1), step + last + odd(one, d)),
            ];
            for (q, by) in moves {
                if self.place(owner, q, side, bits).is_none() {
                    continue;
                }
                // It does not turn round.
                for e in (0..4).filter(|&e| e != side ^ 1) {
                    let next = now + by + if e == side { 0 } else { TURN };
                    let Some(k) = self.place(owner, q, e, bits) else {
                        continue;
                    };
                    if field.cost[k] == 0 || 2 * next + 2 < field.cost[k] & !1 {
                        field.cost[k] = 2 * next + 2;
                        let sum = next + least(q, field.towards);
                        field.open.push(Reverse((sum, next, q, e as u8, k as u32)));
                    }
                }
            }
        }
    }

    /// Columns of a wall that touch another part of it.
    fn touches_itself(branch: &Branch) -> Vec<P3> {
        let mut at: Map<(i32, i32), usize> = Map::default();
        let mut bad = Vec::new();
        for (k, c) in branch.columns.iter().enumerate() {
            let near = SIDES.iter().copied().chain([(0, 0, 0)]);
            for d in near {
                let q = add(c.at, d);
                if let Some(&j) = at.get(&(q.0, q.2)) {
                    let (a, b) = (branch.levels(j), branch.levels(k));
                    if j + 1 < k && a.0 <= b.1 && b.0 <= a.1 {
                        bad.push(c.at);
                    }
                }
            }
            at.insert((c.at.0, c.at.2), k);
        }
        bad
    }

    fn dearer(&mut self, p: P3, by: u32) {
        *self.history.entry((p.0, p.2)).or_insert(0) += by;
        self.know(p);
    }

    /// Make the last part of the shortest way to a sink dearer.
    fn keep_open(&mut self, (i, s): Owner) {
        let net = &self.nets[i];
        let cost = |(p, side): (P3, usize)| self.far((i, s), p, side, EFFORT).unwrap_or(u32::MAX);
        let mut now = (net.from.at, side_of(net.from.flow));
        let mut way = Vec::new();
        while cost(now) > 0 && way.len() < 2_000 {
            way.push(now.0);
            let ahead = (0..4).filter(|&e| e != now.1 ^ 1).flat_map(|e| {
                let (one, two) = (SIDES[e], scale(SIDES[e], 2));
                [one, add(two, UP), add(two, DOWN)].map(|by| (add(now.0, by), e))
            });
            now = ahead.min_by_key(|&n| cost(n)).unwrap_or(now);
        }
        for &p in way.iter().rev().take(KEEP) {
            for d in SIDES.into_iter().chain([(0, 0, 0)]) {
                self.dearer(add(p, d), 2);
            }
        }
    }

    /// Route all branches of net `i` that are missing. Returns the nets that had to give way.
    fn route(&mut self, i: usize) -> Result<Vec<usize>, String> {
        let mut displaced = Vec::new();
        for turn in 0..self.nets[i].to.len() {
            let s = self.order[i][turn];
            if self.trees[i].iter().any(|b| b.sink == s) {
                continue;
            }
            let mut tries = 0;
            let branch = loop {
                let branch = match self.search(i, s, VISITS) {
                    Ok(branch) => branch,
                    // Its own branches may shut a sink in. Keep all others off the way to it.
                    Err(_) if !self.trees[i].is_empty() && self.again[i] < RETRIES => {
                        self.again[i] += 1;
                        self.keep_open((i, s));
                        // Next time before all others that take as many bits.
                        let bits = |s: usize| self.nets[i].to[s].1.bits.len();
                        let wide = |&&o: &&usize| bits(o) > bits(s);
                        let first = self.order[i].iter().take_while(wide).count();
                        self.order[i].remove(turn);
                        self.order[i].insert(first, s);
                        self.remove(i);
                        displaced.push(i);
                        return Ok(displaced);
                    }
                    Err(e) => return Err(e),
                };
                let bad = Self::touches_itself(&branch);
                if bad.is_empty() {
                    break branch;
                }
                tries += 1;
                if tries > RETRIES {
                    return Err(format!("{} runs into itself", branch.name));
                }
                bad.into_iter().for_each(|p| self.dearer(p, TURN));
            };
            let mut gone = Vec::new();
            for (k, c) in branch.columns.iter().enumerate() {
                let (low, high) = branch.levels(k);
                let crossed = branch.crossings.iter().find(|x| x.0 == k).map(|x| x.1);
                let turns = branch.columns.get(k + 1).is_some_and(|n| n.flow != c.flow);
                let ahead = if turns { c.flow } else { (0, 0, 0) };
                for side in [
                    (0, 0, 0),
                    (c.flow.2, 0, c.flow.0),
                    (-c.flow.2, 0, -c.flow.0),
                    ahead,
                ] {
                    let q = add(c.at, side);
                    for &(j, b, m) in self.occupied.get(&(q.0, q.2)).into_iter().flatten() {
                        let (l, h) = self.trees[j][b].levels(m);
                        let through = crossed.is_some_and(|x| (x.0, x.1) == (j, b));
                        if j != i && l <= high && low <= h && !through {
                            gone.push((j, self.trees[j][b].sink));
                        }
                    }
                }
            }
            let mut branch = branch;
            for &(j, sink) in &gone {
                // It may have gone with another one already.
                if let Some(b) = self.trees[j].iter().position(|w| w.sink == sink) {
                    self.fought[self.first[j] + sink] += 1;
                    self.remove_branch(j, b, &mut branch);
                }
                displaced.push(j);
            }
            self.trees[i].push(branch);
            self.index();
        }
        displaced.sort_unstable();
        displaced.dedup();
        Ok(displaced)
    }

    /// Take net `i` away, and the crossings of others with it.
    fn remove(&mut self, i: usize) {
        self.trees[i].clear();
        for wall in self.trees.iter_mut().flatten() {
            wall.crossings.retain(|(_, w)| w.0 != i);
        }
        self.index();
    }

    /// Take a branch away and all that leave it. `new` is a wall that is not in its tree yet.
    fn remove_branch(&mut self, i: usize, b: usize, new: &mut Branch) {
        let tree = std::mem::take(&mut self.trees[i]);
        // Where each of them goes.
        let mut to: Vec<Option<usize>> = Vec::new();
        let mut kept = 0;
        for (k, wall) in tree.iter().enumerate() {
            let stays = k != b && wall.parent.is_none_or(|(q, _)| to[q].is_some());
            to.push(stays.then_some(kept));
            kept += usize::from(stays);
        }
        for (mut wall, place) in tree.into_iter().zip(&to) {
            if place.is_some() {
                wall.parent = wall.parent.and_then(|(q, k)| to[q].map(|q| (q, k)));
                self.trees[i].push(wall);
            }
        }
        for wall in self.trees.iter_mut().flatten().chain([new]) {
            wall.crossings.retain_mut(|(_, w)| {
                if w.0 != i {
                    return true;
                }
                let place = to[w.1];
                w.1 = place.unwrap_or(0);
                place.is_some()
            });
        }
    }

    /// Bring what is derived from the walls up to date.
    fn index(&mut self) {
        self.occupied.clear();
        let columns = self.trees.iter().flatten().flat_map(|w| &w.columns);
        let all: Vec<P3> = columns.map(|c| c.at).collect();
        all.into_iter().for_each(|p| self.know(p));
        let mut touched = Vec::new();
        for (i, tree) in self.trees.iter_mut().enumerate() {
            for (b, wall) in tree.iter_mut().enumerate() {
                let last = wall.columns.len() - 1;
                for (k, c) in wall.columns.iter_mut().enumerate() {
                    let end = k == last || k == 0 && wall.parent.is_some();
                    c.kind = if end { Kind::Repeater } else { Kind::Free };
                    self.occupied
                        .entry((c.at.0, c.at.2))
                        .or_default()
                        .push((i, b, k));
                }
                if let Some((q, k)) = wall.parent {
                    touched.push(((i, q, k), Kind::Dust));
                }
                for &(k, w) in &wall.crossings {
                    for (n, k) in [((i, b), k), ((w.0, w.1), w.2)] {
                        touched.push(((n.0, n.1, k), Kind::Block));
                    }
                }
            }
        }
        for ((i, b, k), kind) in touched {
            let columns = &mut self.trees[i][b].columns;
            if kind == Kind::Block && columns[k].flow.0 != 0 {
                columns[k].kind = Kind::Repeater;
                continue;
            }
            columns[k].kind = kind;
            if kind == Kind::Block && k > 0 && columns[k - 1].kind == Kind::Free {
                columns[k - 1].kind = Kind::Repeater;
            }
        }
    }

    fn walls(&self) -> Walls {
        let mut walls = Walls::default();
        self.trees
            .iter()
            .flatten()
            .for_each(|b| walls.add(b.wall()));
        walls
    }
}

/// The routed buses.
pub struct Spine {
    trees: Vec<Vec<Branch>>,
    names: Vec<String>,
    occupied: Occupied,
}

/// Route all `nets` around the blocks of `tile`, inside `region`. `pins` are those of single wires,
/// with the direction away from the tile; the cells before them stay free.
pub fn route(
    tile: &BuiltTile,
    nets: &[BusNet],
    pins: &[(P3, P3)],
    region: (P3, P3),
) -> Result<Spine, String> {
    if nets.iter().map(|n| n.to.len()).sum::<usize>() > 64 {
        return Err("more than 64 branches".into());
    }
    for net in nets {
        let have = &net.from.bits;
        let out = |b: &Range<i32>| b.start < have.start || b.end > have.end;
        if let Some((name, end)) = net.to.iter().find(|(_, e)| out(&e.bits)) {
            let want = &end.bits;
            return Err(format!(
                "{name} wants bits {want:?} of {}, which has {have:?}",
                net.name
            ));
        }
    }
    let mut r = Router::new(tile, nets, pins, region);
    let mut shut = Vec::new();
    for (i, net) in nets.iter().enumerate() {
        for (s, (name, end)) in net.to.iter().enumerate() {
            let field = r.field((i, s));
            r.fields.insert((i, s), RefCell::new(field));
            if r.far((i, s), net.from.at, side_of(net.from.flow), usize::MAX)
                .is_none()
            {
                shut.push(format!(
                    "{}>{name}: tiles block every way from {:?} to {:?}",
                    net.name, net.from.at, end.at
                ));
            }
        }
    }
    // Then each alone, which finds ways that lead only through themselves.
    if shut.is_empty() {
        for (i, net) in nets.iter().enumerate() {
            let alone = (0..net.to.len()).filter_map(|s| r.search(i, s, ALONE).err());
            shut.extend(alone.map(|e| format!("alone {e}")));
        }
    }
    if !shut.is_empty() {
        return Err(shut.join("; "));
    }
    let mut queue: VecDeque<usize> = (0..nets.len()).collect();
    let mut budget = 40 * nets.len();
    loop {
        while let Some(i) = queue.pop_front() {
            if budget == 0 {
                return Err(format!("the buses do not fit, last {}", nets[i].name));
            }
            budget -= 1;
            let displaced = r.route(i)?;
            queue.extend(displaced);
            let mut seen = Set::default();
            queue.retain(|&j| seen.insert(j));
        }
        match r.walls().resolve() {
            Ok(_) => break,
            Err(stuck) => {
                if budget == 0 {
                    return Err(stuck.what);
                }
                budget -= 1;
                let name = stuck.wall.split('>').next().unwrap_or(&stuck.wall);
                let i = nets.iter().position(|n| n.name == name).ok_or(stuck.what)?;
                for d in SIDES.into_iter().chain([(0, 0, 0)]) {
                    r.dearer(add(stuck.at, d), 2 * TURN);
                }
                r.remove(i);
                queue.push_back(i);
            }
        }
    }
    Ok(Spine {
        occupied: r.occupied,
        trees: r.trees,
        names: nets.iter().map(|n| n.name.clone()).collect(),
    })
}

impl Spine {
    /// The walls, to be built.
    pub fn walls(&self) -> Walls {
        let mut walls = Walls::default();
        self.trees
            .iter()
            .flatten()
            .for_each(|b| walls.add(b.wall()));
        walls
    }

    /// How many columns all walls have together.
    pub fn length(&self) -> usize {
        self.trees.iter().flatten().map(|b| b.columns.len()).sum()
    }

    /// The delay from the source of a bus to each of its sinks, by `NET>SINK`, from what
    /// [`Walls::build`] returned.
    pub fn delays(&self, built: &std::collections::HashMap<String, u32>) -> Vec<(String, u32)> {
        let mut out = Vec::new();
        for tree in &self.trees {
            let mut before: Vec<u32> = Vec::new();
            for wall in tree {
                // What it takes to where the branch leaves.
                let way = wall.parent.map_or(0, |(q, _)| {
                    before[q] + built[&format!("{} until {}", tree[q].name, wall.name)]
                });
                before.push(way);
                out.push((wall.name.clone(), way + built[&wall.name]));
            }
        }
        out
    }

    /// Whether a wall fills the cell or needs it empty.
    pub fn covers(&self, p: P3) -> bool {
        let here = self.occupied.get(&(p.0, p.2)).into_iter().flatten();
        here.copied().any(|(i, b, k)| {
            let (l, h) = self.trees[i][b].levels(k);
            (l..=h).contains(&p.1)
        })
    }

    /// The delay from the source of a bus to a branch called `name` that was added to its walls.
    pub fn delay_to(&self, built: &std::collections::HashMap<String, u32>, name: &str) -> u32 {
        for tree in &self.trees {
            let mut before: Vec<u32> = Vec::new();
            for wall in tree {
                let way = wall.parent.map_or(0, |(q, _)| {
                    before[q] + built[&format!("{} until {}", tree[q].name, wall.name)]
                });
                before.push(way);
                if let Some(part) = built.get(&format!("{} until {name}", wall.name)) {
                    return way + part + built[name];
                }
            }
        }
        panic!("no branch {name}")
    }

    /// A free place to read bit `bit` of a bus, as near to `target` as possible: the repeater that
    /// does it and its direction.
    pub fn tap(
        &self,
        net: &str,
        bit: i32,
        target: P3,
        taken: &dyn Fn(P3) -> bool,
    ) -> Option<(P3, P3)> {
        [4, 3, 2]
            .into_iter()
            .find_map(|room| self.tap_with(net, bit, target, room, taken))
    }

    /// [`Spine::tap`] with `room` free blocks beside the bus.
    fn tap_with(
        &self,
        net: &str,
        bit: i32,
        target: P3,
        room: i32,
        taken: &dyn Fn(P3) -> bool,
    ) -> Option<(P3, P3)> {
        let i = self.names.iter().position(|n| n == net)?;
        let mut best: Option<(i32, P3, P3)> = None;
        for wall in &self.trees[i] {
            if !wall.bits.contains(&bit) {
                continue;
            }
            for (k, c) in wall.columns.iter().enumerate() {
                if c.kind != Kind::Free || k + 1 == wall.columns.len() || !wall.straight(k) {
                    continue;
                }
                let p = add(c.at, scale(UP, 2 * bit));
                let far =
                    (p.0 - target.0).abs() + 2 * (p.1 - target.1).abs() + (p.2 - target.2).abs();
                if best.is_some_and(|b| b.0 <= far) {
                    continue;
                }
                for side in [(c.flow.2, 0, c.flow.0), (-c.flow.2, 0, -c.flow.0)] {
                    let along = c.flow;
                    let free = (1..=room).all(|n| {
                        let q = add(p, scale(side, n));
                        let lanes: &[i32] = if n < 2 { &[0] } else { &[-1, 0, 1] };
                        lanes.iter().all(|&l| {
                            let q = add(q, scale(along, l));
                            (-2..=1).all(|y| !taken(add(q, scale(UP, y))))
                        })
                    });
                    if free {
                        best = Some((far, add(p, side), side));
                    }
                }
            }
        }
        best.map(|(_, p, side)| (p, side))
    }
}
