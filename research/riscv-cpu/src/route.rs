//! Point-to-point routing of single control wires around finished tiles.
//!
//! The search only enters cells where new dust cannot touch, power or be powered by anything
//! foreign, so a routed wire is free of crosstalk by construction. A wire may displace another
//! routed wire, which is then routed again; every displacement makes the place dearer, so the
//! nets settle into paths they can all keep. The design-rule check and the simulation then
//! confirm the result.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};

use crate::bus::Path;
use crate::contract::{add, diode_flow, neg, BuiltTile, DOWN, EAST, NORTH, P3, SOUTH, UP, WEST};

const SIDES: [P3; 4] = [EAST, WEST, SOUTH, NORTH];
const WIRE: &str = "minecraft:white_concrete";
// Repeaters need straight level cells, so slopes and bends cost extra.
const LEVEL: u32 = 2;
const SLOPE: u32 = 5;
const BEND: u32 = 3;
const DISPLACE: u32 = 30;
const RETRIES: usize = 60;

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

struct Router<'a> {
    tile: &'a BuiltTile,
    nets: &'a [Net],
    lo: P3,
    hi: P3,
    /// Cells of routed nets.
    used: HashMap<P3, (usize, Use)>,
    /// First and last cell of each net. Nothing may displace them.
    ends: HashMap<P3, usize>,
    paths: Vec<Option<Path>>,
    /// How often a wire was displaced from a cell.
    history: HashMap<P3, u32>,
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
    let mut r = Router {
        tile,
        nets,
        lo: (lo.0 - margin, lo.1 + 1, lo.2 - margin),
        hi: (hi.0 + margin, hi.1 + margin, hi.2 + margin),
        used: HashMap::new(),
        ends: keep.iter().map(|&p| (p, usize::MAX)).collect(),
        paths: vec![None; nets.len()],
        history: HashMap::new(),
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
    let mut budget = 40 * nets.len();
    while let Some(i) = queue.pop_front() {
        if budget == 0 {
            return Err(format!("nets do not fit, last {:?}", nets[i]));
        }
        budget -= 1;
        queue.extend(r.route(i)?);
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
    paths
        .iter()
        .zip(&delays)
        .try_for_each(|(p, &gt)| p.build(tile, gt))?;
    Ok(delays)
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
        let mut out = Vec::new();
        // Whether the cell must be free of: everything, any signal.
        let mut check = |q: P3, solid_too: bool| -> bool {
            if q == net.from || q == net.to {
                return true;
            }
            if self.ends.get(&q).is_some_and(|&j| j != i) {
                return false;
            }
            if let Some(b) = self.tile.blocks.get(&q) {
                return !solid_too && !is_signal(b);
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
        // A torch or a repeater two below or beside the support could power it.
        let two = add(below, DOWN);
        let powers = |q: P3| {
            self.tile
                .blocks
                .get(&q)
                .is_some_and(|b| is_signal(b) && !b.contains("redstone_wire"))
        };
        if powers(two) {
            return None;
        }
        out.sort_unstable();
        out.dedup();
        Some(out)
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

    fn search(&self, i: usize) -> Result<Path, String> {
        let net = self.nets[i];
        let out = self.output_flow(net.from)?;
        let (start, goal) = (add(net.from, out), add(net.to, neg(net.flow)));
        let mut cache: HashMap<P3, Option<u32>> = HashMap::new();
        let mut price = |p: P3| -> Option<u32> {
            *cache.entry(p).or_insert_with(|| {
                let others = self.conflicts(i, p)?;
                let past = self.history.get(&p).copied().unwrap_or(0);
                Some(others.len() as u32 * DISPLACE * (1 + past) + past)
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
        let guess = |p: P3| LEVEL * ((p.0 - goal.0).abs() + (p.2 - goal.2).abs()) as u32;
        let mut best: HashMap<Node, u32> = HashMap::from([((start, out), 0)]);
        let mut came: HashMap<Node, (Node, Move)> = HashMap::new();
        let mut heap = BinaryHeap::from([Reverse((guess(start), 0, start, out))]);
        let mut found = false;
        while let Some(Reverse((_, cost, p, dir))) = heap.pop() {
            if best[&(p, dir)] < cost {
                continue;
            }
            if p == goal && dir == net.flow {
                found = true;
                break;
            }
            // The first cell has to go straight on: it follows a repeater.
            for d in SIDES.into_iter().filter(|&d| d != neg(dir)) {
                for (step, kind) in [
                    (d, Move::Level),
                    (add(d, UP), Move::Up),
                    (add(d, DOWN), Move::Down),
                ] {
                    let q = add(p, step);
                    // The last cell becomes a repeater, so the wire must arrive on the level.
                    if q == goal && kind != Move::Level {
                        continue;
                    }
                    let gap = match kind {
                        Move::Level => None,
                        Move::Up => Some(add(p, UP)),
                        Move::Down => Some(add(q, UP)),
                    };
                    if !inside(q) || gap.is_some_and(|g| self.tile.blocks.contains_key(&g)) {
                        continue;
                    }
                    let Some(mut extra) = price(q) else { continue };
                    if gap
                        .and_then(|g| self.used.get(&g))
                        .is_some_and(|u| u.0 != i)
                    {
                        extra += DISPLACE;
                    }
                    let slope = if kind == Move::Level { LEVEL } else { SLOPE };
                    let bend = if d == dir { 0 } else { BEND };
                    let next = cost + slope + bend + extra;
                    if best.get(&(q, d)).is_none_or(|&b| next < b) {
                        best.insert((q, d), next);
                        came.insert((q, d), ((p, dir), kind));
                        heap.push(Reverse((next + guess(q), next, q, d)));
                    }
                }
            }
        }
        if !found {
            return Err(format!("no way for {net:?}"));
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
                *self.history.entry(p).or_insert(0) += 1;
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
            self.used.retain(|_, u| u.0 != j);
            self.paths[j] = None;
        }
        self.used
            .extend(gaps.into_iter().map(|g| (g, (i, Use::Gap))));
        for &p in &cells {
            self.used.insert(add(p, DOWN), (i, Use::Support));
            self.used.insert(p, (i, Use::Dust));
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
