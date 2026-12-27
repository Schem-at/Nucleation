//! Point-to-point routing of single control wires around finished tiles.
//!
//! The search only enters cells where new dust cannot touch, power or be powered by anything
//! foreign, so a routed wire is free of crosstalk by construction. A wire may displace another
//! routed wire, which is then routed again; every displacement makes the place dearer, so the
//! nets settle into paths they can all keep. The design-rule check and the simulation then
//! confirm the result.

use std::cell::OnceCell;
use std::cmp::Reverse;
use std::collections::{BinaryHeap, VecDeque};

use crate::bus::Path;
use crate::contract::{
    add, diode_flow, neg, BuiltTile, DOWN, EAST, MAX_DUST_RUN, NORTH, P3, SOUTH, UP, WEST,
};
use crate::hash::{Map as HashMap, Set as HashSet};

const SIDES: [P3; 4] = [EAST, WEST, SOUTH, NORTH];
const WIRE: &str = "minecraft:white_concrete";
// Repeaters need straight level cells, so slopes and bends cost extra.
const LEVEL: u32 = 2;
const SLOPE: u32 = 5;
const BEND: u32 = 3;
const DISPLACE: u32 = 20;
/// What a displacement adds to the price of its cell.
const AGAIN: u32 = 4;
const RETRIES: usize = 60;
/// States one search may visit before it gives up.
const VISITS: usize = 2_000_000;
/// The same for the first try, which knows only the straight distance to the pin.
const QUICK: usize = 150_000;
/// A pin whose surroundings reach at least this many cells is not walled in.
const OPEN: usize = 3_000;
/// How much more than the way to the start the flood looks at.
const BEYOND: u16 = 600;
/// Cells in a row that may be no place for a repeater. Together with the cell before and after
/// them they still fit between two repeaters.
const MAX_ROUGH: u8 = MAX_DUST_RUN as u8 - 3;

/// A wire from the output repeater `from` to the input pin `to`, entering it along `flow`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Net {
    pub from: P3,
    pub to: P3,
    pub flow: P3,
    /// Nets of one group get the same delay.
    pub group: Option<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Move {
    Level,
    Up,
    Down,
}

/// Position and heading.
type Node = (P3, P3);

/// What a routed or reserved cell is used for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Use {
    Dust,
    Support,
    /// Must stay empty: a staircase passes signal diagonally below it.
    Gap,
}

/// What the tile holds in a cell, as far as a wire is concerned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cell {
    Empty,
    Solid,
    /// A block that a repeater, torch or lever powers strongly: dust on any side of it lights up.
    Live,
    Dust,
    Gate,
    /// Powers the block above it.
    Torch,
}

/// The part of the tile the wires may use, as a dense array.
struct Grid {
    lo: P3,
    size: P3,
    cells: Vec<Cell>,
}

impl Grid {
    fn new(tile: &BuiltTile, lo: P3, hi: P3) -> Self {
        let (lo, hi) = (add(lo, (-3, -3, -3)), add(hi, (3, 3, 3)));
        let size = add(add(hi, neg(lo)), (1, 1, 1));
        let mut grid = Self {
            lo,
            size,
            cells: vec![Cell::Empty; size.0 as usize * size.1 as usize * size.2 as usize],
        };
        for (&p, block) in tile
            .blocks
            .range((lo.0, i32::MIN, i32::MIN)..=(hi.0, i32::MAX, i32::MAX))
        {
            if let Some(i) = grid.index(p) {
                grid.cells[i] = if block.contains("redstone_wire") {
                    Cell::Dust
                } else if block.contains("torch") {
                    Cell::Torch
                } else if is_signal(block) {
                    Cell::Gate
                } else {
                    Cell::Solid
                };
            }
        }
        let mut targets: std::collections::HashMap<&str, Option<P3>> = Default::default();
        for (&p, block) in &tile.blocks {
            let powers = *targets.entry(block).or_insert_with(|| {
                if block.contains("lever") {
                    Some(DOWN)
                } else if block.contains("torch") {
                    Some(UP)
                } else {
                    diode_flow(block)
                }
            });
            if let Some(i) = powers.and_then(|d| grid.index(add(p, d))) {
                if grid.cells[i] == Cell::Solid {
                    grid.cells[i] = Cell::Live;
                }
            }
        }
        grid
    }

    fn index(&self, p: P3) -> Option<usize> {
        let (x, y, z) = add(p, neg(self.lo));
        let (w, h, d) = self.size;
        let inside = (0..w).contains(&x) && (0..h).contains(&y) && (0..d).contains(&z);
        inside.then(|| (x as usize * h as usize + y as usize) * d as usize + z as usize)
    }

    fn at(&self, p: P3) -> Cell {
        self.index(p).map_or(Cell::Empty, |i| self.cells[i])
    }
}

struct Router<'a> {
    tile: &'a BuiltTile,
    grid: Grid,
    nets: &'a [Net],
    lo: P3,
    hi: P3,
    /// Cells of routed nets.
    used: HashMap<P3, (usize, Use)>,
    /// The same by net.
    taken: Vec<Vec<P3>>,
    /// First and last cell of each net. Nothing may displace them.
    ends: HashMap<P3, usize>,
    paths: Vec<Option<Path>>,
    /// How often a wire was displaced from a cell.
    history: HashMap<P3, u32>,
    /// [`Router::field`] of the nets that needed it.
    fields: Vec<OnceCell<Vec<u16>>>,
    /// Overrate the rest of the way: searches over long distances stay near the straight line,
    /// and wires may get a little longer than necessary.
    hurry: bool,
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

/// Route all nets and place them in the tile. Wires stay within `margin` blocks of it and above
/// its lowest layer. Returns the delay of each net in game ticks; every wire ends in a repeater
/// one block before its pin. Cells in `keep` and their surroundings are left alone.
pub fn connect(
    tile: &mut BuiltTile,
    nets: &[Net],
    keep: &[P3],
    margin: i32,
) -> Result<Vec<u32>, String> {
    let (lo, hi) = tile.bounds();
    let region = (
        (lo.0 - margin, lo.1 + 1, lo.2 - margin),
        (hi.0 + margin, hi.1 + margin, hi.2 + margin),
    );
    let paths = find(tile, nets, keep, region, false)?;
    paths.iter().try_for_each(|(p, gt)| p.build(tile, *gt))?;
    Ok(paths.into_iter().map(|p| p.1).collect())
}

/// As [`connect`], with the wires inside `region`.
pub fn connect_within(
    tile: &mut BuiltTile,
    nets: &[Net],
    keep: &[P3],
    region: (P3, P3),
) -> Result<Vec<u32>, String> {
    let paths = find(tile, nets, keep, region, false)?;
    paths.iter().try_for_each(|(p, gt)| p.build(tile, *gt))?;
    Ok(paths.into_iter().map(|p| p.1).collect())
}

/// As [`connect`], without placing anything: the wires, which stay inside `region`, and the delay
/// each is to be built with.
pub fn connect_in(
    tile: &BuiltTile,
    nets: &[Net],
    keep: &[P3],
    region: (P3, P3),
) -> Result<Vec<(Path, u32)>, String> {
    find(tile, nets, keep, region, true)
}

fn find(
    tile: &BuiltTile,
    nets: &[Net],
    keep: &[P3],
    (lo, hi): (P3, P3),
    hurry: bool,
) -> Result<Vec<(Path, u32)>, String> {
    if nets.len() > 128 {
        return Err("more than 128 nets at once".into());
    }
    let mut r = Router {
        tile,
        grid: Grid::new(tile, lo, hi),
        nets,
        lo,
        hi,
        used: HashMap::default(),
        taken: vec![Vec::new(); nets.len()],
        ends: keep.iter().map(|&p| (p, usize::MAX)).collect(),
        paths: vec![None; nets.len()],
        history: HashMap::default(),
        fields: vec![OnceCell::new(); nets.len()],
        hurry,
    };
    for (i, net) in nets.iter().enumerate() {
        for p in [
            add(net.from, r.output_flow(net.from)?),
            add(net.to, neg(net.flow)),
        ] {
            if let Some(j) = r.ends.insert(p, i) {
                return Err(format!("nets {j} and {i} both need {p:?}"));
            }
        }
    }
    let length = |n: &Net| (n.from.0 - n.to.0).abs() + (n.from.2 - n.to.2).abs();
    let mut order: Vec<usize> = (0..nets.len()).collect();
    order.sort_by_key(|&i| length(&nets[i]));
    let mut queue = VecDeque::from(order);
    let mut budget = 10 * nets.len() + 40;
    let mut failed = Vec::new();
    while let Some(i) = queue.pop_front() {
        if budget == 0 {
            failed.push(format!("nets do not fit, last {:?}", nets[i]));
            break;
        }
        budget -= 1;
        let displaced = r.route(i).unwrap_or_else(|e| {
            failed.push(format!("net {i}: {e}"));
            Vec::new()
        });
        queue.extend(displaced);
    }
    if !failed.is_empty() {
        return Err(failed.join("\n"));
    }
    let paths: Vec<Path> = r.paths.into_iter().flatten().collect();
    let least = paths
        .iter()
        .map(Path::min_delay)
        .collect::<Result<Vec<u32>, _>>()?;
    let delay = |i: usize| {
        let same =
            |j: &usize| i == *j || nets[i].group.is_some() && nets[i].group == nets[*j].group;
        (0..nets.len())
            .filter(same)
            .map(|j| least[j])
            .max()
            .unwrap_or(0)
    };
    let delays: Vec<u32> = (0..nets.len()).map(delay).collect();
    Ok(paths.into_iter().zip(delays).collect())
}

impl Router<'_> {
    fn output_flow(&self, pin: P3) -> Result<P3, String> {
        let block = self
            .tile
            .blocks
            .get(&pin)
            .ok_or_else(|| format!("nothing at {pin:?}"))?;
        diode_flow(block).ok_or_else(|| format!("{pin:?} is not a repeater"))
    }

    /// The routed nets that dust of net `i` at `p` would disturb, or `None` if it would disturb
    /// the tile itself.
    fn conflicts(&self, i: usize, p: P3) -> Option<Vec<usize>> {
        let net = &self.nets[i];
        if p == add(net.to, neg(net.flow)) {
            return self.pin_is_free(i, p).then(Vec::new);
        }
        let mut out = Vec::new();
        // Whether the cell must be free of: everything, any signal.
        let mut check = |q: P3, solid_too: bool| -> bool {
            if q == net.from || q == net.to {
                return true;
            }
            if self.ends.get(&q).is_some_and(|&j| j != i) {
                return false;
            }
            match self.grid.at(q) {
                Cell::Empty => {}
                Cell::Solid => return !solid_too,
                Cell::Live | Cell::Dust | Cell::Gate | Cell::Torch => return false,
            }
            if let Some(&(j, what)) = self.used.get(&q) {
                if j != i && (solid_too || what == Use::Dust) {
                    out.push(j);
                }
            }
            true
        };
        let below = add(p, DOWN);
        let own_cells = p != net.from && p != net.to && check(p, true) && check(below, true);
        if !own_cells || !check(add(p, UP), false) {
            return None;
        }
        for d in SIDES {
            let side = add(p, d);
            let clear =
                check(side, true) && check(add(side, UP), false) && check(add(side, DOWN), false);
            if !clear {
                return None;
            }
        }
        // A torch two below would power the support.
        let two = add(below, DOWN);
        if self.grid.at(two) == Cell::Torch {
            return None;
        }
        out.sort_unstable();
        out.dedup();
        Some(out)
    }

    /// Whether the repeater before a pin fits. It may stand on a block that is already there, and
    /// only a repeater or comparator beside it could disturb it, by locking it.
    fn pin_is_free(&self, i: usize, p: P3) -> bool {
        let net = &self.nets[i];
        let below = self.grid.at(add(p, DOWN));
        let beside = SIDES
            .into_iter()
            .filter(|&d| d != net.flow && d != neg(net.flow));
        self.grid.at(p) == Cell::Empty
            && matches!(below, Cell::Empty | Cell::Solid | Cell::Live)
            && beside
                .map(|d| self.grid.at(add(p, d)))
                .all(|c| c != Cell::Gate)
    }

    /// Route net `i` and return the nets it displaced. A path that would touch itself, or has
    /// no room for repeaters, makes its cells dearer and is searched again.
    fn route(&mut self, i: usize) -> Result<Vec<usize>, String> {
        let mut problem = String::new();
        for _ in 0..RETRIES {
            let path = self.search(i)?;
            let cells = path.cells();
            let mut avoid = touching(&cells);
            if let Err(e) = path.min_delay() {
                problem = e;
                avoid.extend(cells);
            } else if avoid.is_empty() {
                return self.occupy(i, path);
            }
            for p in avoid {
                *self.history.entry(p).or_insert(0) += BEND;
            }
        }
        Err(format!(
            "net {:?} has no clean path {problem}",
            self.nets[i]
        ))
    }

    /// The number of cells from which a wire could reach `goal`, if they are few.
    fn enclosed(&self, i: usize, goal: P3) -> Option<usize> {
        let mut seen: HashSet<P3> = HashSet::from_iter([goal]);
        let mut queue = VecDeque::from([goal]);
        while let Some(p) = queue.pop_front() {
            if seen.len() >= OPEN {
                return None;
            }
            for d in SIDES {
                for q in [add(p, d), add(add(p, d), UP), add(add(p, d), DOWN)] {
                    if !seen.contains(&q) && self.conflicts(i, q).is_some() {
                        seen.insert(q);
                        queue.push_back(q);
                    }
                }
            }
        }
        Some(seen.len())
    }

    /// Whether dust in cell `p` would disturb no block of the tile, whatever net it belongs to.
    fn fits(&self, p: P3) -> bool {
        let quiet = |q: P3| matches!(self.grid.at(q), Cell::Empty | Cell::Solid);
        let empty = |q: P3| self.grid.at(q) == Cell::Empty;
        let below = add(p, DOWN);
        empty(p)
            && empty(below)
            && quiet(add(p, UP))
            && self.grid.at(add(below, DOWN)) != Cell::Torch
            && SIDES.into_iter().all(|d| {
                let side = add(p, d);
                empty(side) && quiet(add(side, UP)) && quiet(add(side, DOWN))
            })
    }

    /// What it costs to get to `goal` from every cell if there were only the tile and no bends,
    /// subtracted from `u16::MAX`: the memory of cells that are not reached stays untouched.
    fn field(&self, i: usize, goal: P3) -> Vec<u16> {
        let net = &self.nets[i];
        let near = |p: P3| {
            [net.from, net.to]
                .iter()
                .any(|e| (e.0 - p.0).abs() <= 3 && (e.1 - p.1).abs() <= 3 && (e.2 - p.2).abs() <= 3)
        };
        let (lo, hi) = (self.lo, self.hi);
        let mut saved = vec![0; self.grid.cells.len()];
        let mut rings: [Vec<P3>; 8] = Default::default();
        if let Some(k) = self.grid.index(goal) {
            saved[k] = u16::MAX;
            rings[0].push(goal);
        }
        let (mut now, mut empty) = (0u16, 0);
        // Nothing far beyond the start is of any use.
        let start = self.output_flow(net.from).map(|out| add(net.from, out));
        let start = start.ok().and_then(|p| self.grid.index(p));
        let mut end = u16::MAX - 8;
        while empty < rings.len() && now < end {
            if let Some(there) = start.map(|k| u16::MAX - saved[k]).filter(|&c| c <= now) {
                end = end.min(there.saturating_add(BEYOND));
            }
            empty += 1;
            while let Some(p) = rings[now as usize % 8].pop() {
                empty = 0;
                if self.grid.index(p).is_none_or(|k| u16::MAX - saved[k] < now) {
                    continue;
                }
                for d in SIDES {
                    for (up, by) in [((0, 0, 0), LEVEL), (UP, SLOPE), (DOWN, SLOPE)] {
                        let q = add(add(p, d), up);
                        let inside = (lo.0..=hi.0).contains(&q.0)
                            && (lo.1..=hi.1).contains(&q.1)
                            && (lo.2..=hi.2).contains(&q.2);
                        let next = now + by as u16;
                        let Some(k) = self.grid.index(q).filter(|_| inside) else {
                            continue;
                        };
                        if u16::MAX - saved[k] <= next {
                            continue;
                        }
                        let free = if near(q) {
                            self.conflicts(i, q).is_some()
                        } else {
                            self.fits(q)
                        };
                        if free {
                            saved[k] = u16::MAX - next;
                            rings[next as usize % 8].push(q);
                        }
                    }
                }
            }
            now += 1;
        }
        saved
    }

    /// First with the straight distance as guide, then, if that leads into too many dead ends, with
    /// the true one.
    fn search(&self, i: usize) -> Result<Path, String> {
        self.search_with(i, None, QUICK).or_else(|_| {
            let net = &self.nets[i];
            let goal = add(net.to, neg(net.flow));
            let field = self.fields[i].get_or_init(|| self.field(i, goal));
            self.search_with(i, Some(field), VISITS)
        })
    }

    fn search_with(&self, i: usize, field: Option<&[u16]>, most: usize) -> Result<Path, String> {
        let net = self.nets[i];
        let out = self.output_flow(net.from)?;
        let (start, goal) = (add(net.from, out), add(net.to, neg(net.flow)));
        // The nets that would have to give way for a cell, a bit for each, and its history. A net
        // gives way as a whole, so a wire pays for it once.
        let mut cache: HashMap<P3, Option<(u128, u32)>> = HashMap::default();
        let mut price = |p: P3| -> Option<(u128, u32)> {
            *cache.entry(p).or_insert_with(|| {
                let others = self.conflicts(i, p)?;
                let past = self.history.get(&p).copied().unwrap_or(0);
                Some((others.iter().fold(0, |m, &j| m | 1 << j), past))
            })
        };
        if price(start).is_none() || price(goal).is_none() {
            return Err(format!("no room at the ends of {net:?}"));
        }
        let (lo, hi) = (self.lo, self.hi);
        let inside = |p: P3| {
            (lo.0..=hi.0).contains(&p.0)
                && (lo.1..=hi.1).contains(&p.1)
                && (lo.2..=hi.2).contains(&p.2)
        };
        // Every level of height costs one slope in place of a level step.
        let guess = |p: P3| {
            let (x, y, z) = (p.0 - goal.0, p.1 - goal.1, p.2 - goal.2);
            LEVEL * (x.abs() + z.abs()) as u32 + (SLOPE - LEVEL) * y.unsigned_abs()
        };
        let guess = |p: P3| {
            if let Some(field) = field {
                let far = self.grid.index(p).map_or(u16::MAX, |k| u16::MAX - field[k]);
                // Bends come on top.
                u32::from(far) * 9 / 8
            } else if self.hurry {
                guess(p) * 3 / 2
            } else {
                guess(p)
            }
        };
        if let Some(cells) = self.enclosed(i, goal) {
            return Err(format!(
                "{net:?} is walled in, only {cells} cells reach the pin"
            ));
        }
        // Cost, how the wire arrived, how many cells in a row could not hold a repeater, and the nets
        // that gave way.
        let mut best: HashMap<Node, (u32, Move, u8, u128)> = HashMap::default();
        best.insert((start, out), (0, Move::Level, 0, 0));
        let mut came: HashMap<Node, (Node, Move)> = HashMap::default();
        let mut heap = BinaryHeap::from([Reverse((guess(start), 0, start, out))]);
        let mut found = false;
        let (mut visits, mut nearest) = (0, (guess(start), start));
        while let Some(Reverse((_, cost, p, dir))) = heap.pop() {
            let (least, arrived, rough, over) = best[&(p, dir)];
            if least < cost {
                continue;
            }
            if p == goal && dir == net.flow {
                found = true;
                break;
            }
            visits += 1;
            if visits > most {
                break;
            }
            nearest = nearest.min((guess(p), p));
            // The first cell has to go straight on: it follows a repeater.
            for d in SIDES.into_iter().filter(|&d| d != neg(dir)) {
                for (step, kind) in [
                    (d, Move::Level),
                    (add(d, UP), Move::Up),
                    (add(d, DOWN), Move::Down),
                ] {
                    let q = add(p, step);
                    let straight = d == dir && arrived == Move::Level && kind == Move::Level;
                    let rough = if straight { 0 } else { rough + 1 };
                    // It takes two more cells after a slope, and one after a bend, to get to a
                    // place for a repeater. Only the cheapest way to a cell is kept, so that way
                    // must not end without one.
                    let need = match (kind, d == dir) {
                        (Move::Level, true) => 0,
                        (Move::Level, false) => 1,
                        _ => 2,
                    };
                    if rough + need > MAX_ROUGH {
                        continue;
                    }
                    // The last cell becomes a repeater, so the wire must arrive on the level.
                    if q == goal && kind != Move::Level {
                        continue;
                    }
                    let gap = match kind {
                        Move::Level => None,
                        Move::Up => Some(add(p, UP)),
                        Move::Down => Some(add(q, UP)),
                    };
                    if !inside(q) || gap.is_some_and(|g| self.grid.at(g) != Cell::Empty) {
                        continue;
                    }
                    let Some((mut met, past)) = price(q) else {
                        continue;
                    };
                    if let Some(u) = gap.and_then(|g| self.used.get(&g)) {
                        met |= if u.0 == i { 0 } else { 1 << u.0 };
                    }
                    let extra = (met & !over).count_ones() * (DISPLACE + past) + past;
                    let slope = if kind == Move::Level { LEVEL } else { SLOPE };
                    let bend = if d == dir { 0 } else { BEND };
                    let next = cost + slope + bend + extra;
                    if best.get(&(q, d)).is_none_or(|b| next < b.0) {
                        best.insert((q, d), (next, kind, rough, met | over));
                        came.insert((q, d), ((p, dir), kind));
                        heap.push(Reverse((next + guess(q), next, q, d)));
                    }
                }
            }
        }
        if !found {
            return Err(format!(
                "no way for {net:?}, came as far as {:?} in {visits} steps",
                nearest.1
            ));
        }
        Ok(trace((goal, net.flow), &came, (start, out)))
    }

    /// Record the path of net `i` and take away the nets in its way.
    fn occupy(&mut self, i: usize, path: Path) -> Result<Vec<usize>, String> {
        let cells = path.cells();
        let slopes = cells.windows(2).filter(|w| w[0].1 != w[1].1);
        let gaps: Vec<P3> = slopes
            .map(|w| add(if w[0].1 < w[1].1 { w[0] } else { w[1] }, UP))
            .collect();
        let mut displaced = Vec::new();
        for &p in &cells {
            for j in self.conflicts(i, p).ok_or("path through a blocked cell")? {
                *self.history.entry(p).or_insert(0) += AGAIN;
                displaced.push(j);
            }
        }
        displaced.extend(
            gaps.iter()
                .filter_map(|g| self.used.get(g))
                .map(|u| u.0)
                .filter(|&j| j != i),
        );
        displaced.sort_unstable();
        displaced.dedup();
        for &j in &displaced {
            for p in std::mem::take(&mut self.taken[j]) {
                if self.used.get(&p).is_some_and(|u| u.0 == j) {
                    self.used.remove(&p);
                }
            }
            self.paths[j] = None;
        }
        let gaps = gaps.into_iter().map(|g| (g, Use::Gap));
        let supports = cells.iter().map(|&p| (add(p, DOWN), Use::Support));
        let dust = cells.iter().map(|&p| (p, Use::Dust));
        for (p, what) in gaps.chain(supports).chain(dust) {
            self.used.insert(p, (i, what));
            self.taken[i].push(p);
        }
        self.paths[i] = Some(path);
        Ok(displaced)
    }
}

/// The cells of a wire that are connected to another part of it than the next one.
fn touching(cells: &[P3]) -> Vec<P3> {
    let set: HashSet<P3> = cells.iter().copied().collect();
    let links = |a: P3| {
        let near = SIDES.iter().flat_map(|&d| {
            let side = add(a, d);
            [side, add(side, UP), add(side, DOWN)]
        });
        near.filter(|q| set.contains(q)).count()
    };
    let last = cells.len() - 1;
    let want = |k: usize| usize::from(k > 0) + usize::from(k < last);
    cells
        .iter()
        .enumerate()
        .filter(|&(k, &a)| links(a) != want(k))
        .map(|(_, &a)| a)
        .collect()
}

fn trace(mut at: Node, came: &HashMap<Node, (Node, Move)>, start: Node) -> Path {
    let mut steps = Vec::new();
    while at != start {
        let (before, kind) = came[&at];
        steps.push((at.1, kind));
        at = before;
    }
    steps
        .iter()
        .rev()
        .fold(Path::on(start.0, start.1, WIRE), |path, &(dir, kind)| {
            let path = path.turn(dir);
            match kind {
                Move::Level => path.ahead(1),
                Move::Up => path.climb(1),
                Move::Down => path.descend(1),
            }
        })
}
