//! Finds places for the tiles: a small box around all of them, short buses, room for the wires.
//!
//! Tiles are packed by what they really fill, in cells of [`CELL`] blocks, not by their boxes. So a
//! small tile goes into the recess of a large one, and two shafts interlock. Around every tile and in
//! front of every pin some cells stay free for the buses.
//!
//! The search is simulated annealing over position and orientation of all tiles at once. It is
//! seeded, so the same tiles always get the same places.

use crate::assembly::Flip;
use crate::contract::{add, neg, scale, BuiltTile, P3};

/// Side of a cell in blocks.
pub const CELL: i32 = 4;
/// The space searched, in cells.
const SPACE: P3 = (150, 90, 170);
/// What a block of bus or of wire is worth, in cells of volume.
const BUS: f64 = 70.0;
const WIRE: f64 = 8.0;
/// Blocks before the pins of a bus that stay free.
const RUNWAY: i32 = 14;
/// How much of that has to be inside the machine.
const OUTSIDE: i32 = 8;
/// Going up or down takes a ramp or a staircase. A bus is up to 64 blocks high itself, and one that
/// has to climb far in a tight place gets into its own way, so its cost grows with the square.
const CLIMB: f64 = 9.0;

/// A pin as the placer sees it.
#[derive(Clone, Copy, Debug)]
pub struct Pin {
    pub at: P3,
    /// Away from the tile.
    pub away: P3,
    /// Bits stacked above each other.
    pub height: i32,
}

/// What limits a tile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rule {
    Free,
    /// Always in this orientation. Nothing may stand between its screen, a box in its own
    /// coordinates, and whoever looks at it from the north.
    Screen(u8, (P3, P3)),
    /// On an outer side of the machine, its own west side outermost.
    Outside,
}

pub struct Item<'a> {
    pub name: &'a str,
    pub tile: &'a BuiltTile,
    pub pins: Vec<Pin>,
    pub rule: Rule,
}

/// Pins that belong together, the source first: item and pin.
#[derive(Clone, Debug)]
pub struct Link {
    pub ends: Vec<(usize, usize)>,
    pub bus: bool,
}

/// Where a tile goes: orientation, then the place of its lowest corner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub flip: Flip,
    pub at: P3,
}

/// How a found plan is.
#[derive(Clone, Debug)]
pub struct Plan {
    pub places: Vec<Place>,
    pub cost: f64,
    /// Blocks in the box around all tiles.
    pub volume: u64,
}

/// A tile in one orientation, in cells from its lowest corner.
struct Shape {
    solid: Vec<P3>,
    /// Cells beside the solid ones and before the pins.
    halo: Vec<P3>,
    size: P3,
    /// The box with the first cells before the pins of buses in it.
    reach: (P3, P3),
    /// In blocks.
    pins: Vec<P3>,
    /// Moves the pins to the levels at which their buses run.
    lift: i32,
    /// Column of the screen, with one block of sight.
    view: Option<(P3, P3)>,
    outer: P3,
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() >> 16) as usize % n
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    fn within(&mut self, r: i32) -> i32 {
        self.below(2 * r as usize + 1) as i32 - r
    }
}

fn least(p: P3, q: P3) -> P3 {
    (p.0.min(q.0), p.1.min(q.1), p.2.min(q.2))
}

fn most(p: P3, q: P3) -> P3 {
    (p.0.max(q.0), p.1.max(q.1), p.2.max(q.2))
}

fn cell(p: P3) -> P3 {
    (
        p.0.div_euclid(CELL),
        p.1.div_euclid(CELL),
        p.2.div_euclid(CELL),
    )
}

fn shape(item: &Item, flip: Flip, clearance: i32) -> Shape {
    let bounds = item.tile.bounds();
    let shift = flip.shift(bounds);
    let place = |p: P3| add(flip.point(p), shift);
    // Buses along x run on odd levels, those along z on even ones.
    let vote: i32 = item
        .pins
        .iter()
        .filter(|p| p.height > 4)
        .map(|p| {
            let odd = place(p.at).1 % 2 != 0;
            let along_x = flip.point(p.away).0 != 0;
            if odd == along_x {
                1
            } else {
                -1
            }
        })
        .sum();
    let lift = i32::from(vote < 0);
    let mut count = std::collections::HashMap::<P3, u32>::new();
    for &p in item.tile.blocks.keys() {
        *count.entry(cell(add(place(p), (0, lift, 0)))).or_default() += 1;
    }
    let solid: std::collections::BTreeSet<P3> = count.into_keys().collect();
    let mut halo = std::collections::BTreeSet::new();
    let sides = [(1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1)];
    for &c in &solid {
        for d in sides {
            for n in 1..=clearance {
                halo.insert(add(c, scale(d, n)));
            }
        }
        halo.insert(add(c, (0, 1, 0)));
        halo.insert(add(c, (0, -1, 0)));
    }
    let mut pins = Vec::new();
    let mut reach = (
        (0, 0, 0),
        solid
            .iter()
            .fold((0, 0, 0), |m, c| most(m, add(*c, (1, 1, 1)))),
    );
    for pin in &item.pins {
        let at = add(place(pin.at), (0, lift, 0));
        pins.push(at);
        let away = flip.point(pin.away);
        let bus = pin.height > 4;
        if bus {
            let far = cell(add(at, scale(away, OUTSIDE)));
            reach = (least(reach.0, far), most(reach.1, add(far, (1, 1, 1))));
        }
        for n in 1..=if bus { RUNWAY } else { 6 } {
            // A bus gets room to turn and to climb to either side.
            let wide = if bus && n > 4 { CELL } else { 0 };
            for side in [-wide, 0, wide] {
                let q = add(scale(away, n), (away.2 * side, 0, away.0 * side));
                for y in (0..2 * pin.height)
                    .step_by(CELL as usize)
                    .chain([2 * pin.height - 1])
                {
                    halo.insert(cell(add(at, add(q, (0, y, 0)))));
                }
            }
        }
    }
    let halo = halo.difference(&solid).copied().collect();
    let hi = solid.iter().fold((0, 0, 0), |m: P3, c| {
        (m.0.max(c.0), m.1.max(c.1), m.2.max(c.2))
    });
    let view = match item.rule {
        Rule::Screen(_, (a, b)) => {
            let (a, b) = (cell(place(a)), cell(place(b)));
            Some((
                (a.0.min(b.0), a.1.min(b.1), a.2.min(b.2)),
                (a.0.max(b.0), a.1.max(b.1), a.2.max(b.2)),
            ))
        }
        _ => None,
    };
    Shape {
        solid: solid.into_iter().collect(),
        halo,
        size: add(hi, (1, 1, 1)),
        reach,
        pins,
        lift,
        view,
        outer: flip.point((-1, 0, 0)),
    }
}

struct Search<'a> {
    shapes: &'a [Vec<Shape>],
    rules: Vec<Rule>,
    links: &'a [Link],
    /// The links of each item.
    of: Vec<Vec<usize>>,
    solid: Vec<u8>,
    halo: Vec<u8>,
    at: Vec<P3>,
    turn: Vec<usize>,
}

impl Search<'_> {
    fn index(p: P3) -> usize {
        ((p.0 * SPACE.1 + p.1) * SPACE.2 + p.2) as usize
    }

    fn shape(&self, i: usize) -> &Shape {
        &self.shapes[i][self.turn[i]]
    }

    fn inside(&self, i: usize) -> bool {
        let (p, s) = (self.at[i], self.shape(i).size);
        p.0 >= 6
            && p.1 >= 6
            && p.2 >= 6
            && p.0 + s.0 <= SPACE.0 - 6
            && p.1 + s.1 <= SPACE.1 - 6
            && p.2 + s.2 <= SPACE.2 - 6
    }

    fn put(&mut self, i: usize, on: bool) {
        let shape = &self.shapes[i][self.turn[i]];
        let at = self.at[i];
        let change = |v: &mut u8| *v = if on { *v + 1 } else { *v - 1 };
        for &c in &shape.solid {
            change(&mut self.solid[Self::index(add(c, at))]);
        }
        for &c in &shape.halo {
            change(&mut self.halo[Self::index(add(c, at))]);
        }
    }

    /// Cells in which item `i` collides, or something above `most`, if it is more than that. `down`:
    /// it is put down, so it meets itself.
    fn collisions(&self, i: usize, down: bool, most: f64) -> f64 {
        let shape = self.shape(i);
        let at = self.at[i];
        let own = if down {
            4 * shape.solid.len() as u32
        } else {
            0
        };
        let most = if most < 1e9 {
            most as u32 + own
        } else {
            u32::MAX
        };
        let mut n = 0u32;
        for some in shape.solid.chunks(256) {
            for &c in some {
                let k = Self::index(add(c, at));
                n += 4 * u32::from(self.solid[k]) + u32::from(self.halo[k]);
            }
            if n > most {
                return f64::from(n - own.min(n)) + 1.0;
            }
        }
        for some in shape.halo.chunks(256) {
            for &c in some {
                n += u32::from(self.solid[Self::index(add(c, at))]);
            }
            if n > most {
                return f64::from(n - own.min(n)) + 1.0;
            }
        }
        n -= own;
        for (j, rule) in self.rules.iter().enumerate() {
            let (screen, other) = match (rule, self.rules[i]) {
                (Rule::Screen(..), _) if j != i => (j, i),
                (_, Rule::Screen(..)) if j != i => (i, j),
                _ => continue,
            };
            let (lo, hi) = self.shape(screen).view.unwrap_or_default();
            let (lo, hi) = (add(lo, self.at[screen]), add(hi, self.at[screen]));
            let (a, s) = (self.at[other], self.shape(other).size);
            let cut = |l: i32, h: i32, a: i32, s: i32| (h.min(a + s - 1) - l.max(a) + 1).max(0);
            let across = cut(lo.0, hi.0, a.0, s.0) * cut(lo.1, hi.1, a.1, s.1);
            n += (across * cut(0, hi.2, a.2, s.2)) as u32;
        }
        f64::from(n)
    }

    fn bounds(&self) -> (P3, P3) {
        let (mut lo, mut hi) = (SPACE, (0, 0, 0));
        for i in 0..self.at.len() {
            let (a, reach) = (self.at[i], self.shape(i).reach);
            lo = least(lo, add(a, reach.0));
            hi = most(hi, add(a, reach.1));
        }
        (lo, hi)
    }

    /// Volume of the box, and how far the panel is from its sides.
    fn frame(&self) -> f64 {
        let (lo, hi) = self.bounds();
        let d = add(hi, neg(lo));
        let mut cost = f64::from(d.0) * f64::from(d.1) * f64::from(d.2);
        for (i, rule) in self.rules.iter().enumerate() {
            if *rule == Rule::Outside {
                let (a, s, out) = (self.at[i], self.shape(i).size, self.shape(i).outer);
                let far = match out {
                    (1, ..) => hi.0 - a.0 - s.0,
                    (-1, ..) => a.0 - lo.0,
                    (_, _, 1) => hi.2 - a.2 - s.2,
                    _ => a.2 - lo.2,
                };
                cost += 3_000.0 * f64::from(far);
            }
        }
        cost
    }

    fn length(&self, l: usize) -> f64 {
        let link = &self.links[l];
        let pin = |&(i, k): &(usize, usize)| add(self.shape(i).pins[k], scale(self.at[i], CELL));
        let from = pin(&link.ends[0]);
        let mut sum = 0.0;
        for end in &link.ends[1..] {
            let to = pin(end);
            let flat = (to.0 - from.0).abs() + (to.2 - from.2).abs();
            let up = (to.1 - from.1).abs();
            sum += f64::from(flat).max(f64::from(up) * if link.bus { 2.33 } else { 1.0 })
                + CLIMB
                    * f64::from(up)
                    * if link.bus {
                        0.4 + f64::from(up) / 30.0
                    } else {
                        0.3
                    };
        }
        sum * if link.bus { BUS } else { WIRE }
    }

    fn lengths(&self, items: &[usize]) -> f64 {
        let mut links: Vec<usize> = items
            .iter()
            .flat_map(|&i| self.of[i].iter().copied())
            .collect();
        links.sort_unstable();
        links.dedup();
        links.into_iter().map(|l| self.length(l)).sum()
    }
}

/// Anneal once. `steps` moves, from the state of random seed `seed`.
fn anneal(
    items: &[Item],
    shapes: &[Vec<Shape>],
    links: &[Link],
    seed: u64,
    steps: usize,
) -> Option<Plan> {
    let n = items.len();
    let cells = (SPACE.0 * SPACE.1 * SPACE.2) as usize;
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut s = Search {
        shapes,
        rules: items.iter().map(|i| i.rule).collect(),
        links,
        of: (0..n)
            .map(|i| {
                let mine = |l: &&usize| links[**l].ends.iter().any(|e| e.0 == i);
                (0..links.len())
                    .collect::<Vec<_>>()
                    .iter()
                    .filter(mine)
                    .copied()
                    .collect()
            })
            .collect(),
        solid: vec![0; cells],
        halo: vec![0; cells],
        at: vec![(0, 0, 0); n],
        turn: vec![0; n],
    };
    for i in 0..n {
        s.turn[i] = match items[i].rule {
            Rule::Screen(code, _) => code as usize,
            _ => rng.below(8),
        };
        let size = s.shape(i).size;
        // The large ones start in the middle, one behind the other.
        let spread = 20;
        s.at[i] = (
            (SPACE.0 - size.0) / 2 + rng.within(spread),
            (SPACE.1 - size.1) / 2 + rng.within(8),
            match items[i].rule {
                Rule::Screen(..) => 8,
                _ => (80 + rng.within(spread) - size.2 / 2).max(6),
            },
        );
        while !s.inside(i) {
            s.at[i] = (
                6 + rng.below((SPACE.0 - size.0 - 11).max(1) as usize) as i32,
                6 + rng.below((SPACE.1 - size.1 - 11).max(1) as usize) as i32,
                6 + rng.below((SPACE.2 - size.2 - 11).max(1) as usize) as i32,
            );
        }
        s.put(i, true);
    }
    let weight: Vec<f64> = (0..n)
        .map(|i| (s.shape(i).solid.len() as f64).powf(0.25).max(3.0))
        .collect();
    let total: f64 = weight.iter().sum();
    let (hot, cold) = (30_000.0_f64, 60.0_f64);
    for step in 0..steps {
        let t = step as f64 / steps as f64;
        let heat = hot * (cold / hot).powf(t);
        let clash = 60.0 * 200.0_f64.powf((t * 1.15).min(1.0));
        let mut pick = rng.unit() * total;
        let i = (0..n)
            .find(|&i| {
                pick -= weight[i];
                pick < 0.0
            })
            .unwrap_or(n - 1);
        let j = rng.below(n);
        let swap = rng.below(20) == 0
            && i != j
            && !matches!(items[i].rule, Rule::Screen(..))
            && !matches!(items[j].rule, Rule::Screen(..));
        let moved: &[usize] = if swap { &[i, j] } else { &[i] };
        let before = (s.at[i], s.turn[i], s.at[j], s.turn[j]);
        let old_shape = s.lengths(moved) + s.frame();
        if swap {
            let (a, b) = (s.shape(i).size, s.shape(j).size);
            let middle = |p: P3, q: P3| (p.0 + q.0 / 2, p.1 + q.1 / 2, p.2 + q.2 / 2);
            let (ci, cj) = (middle(s.at[i], a), middle(s.at[j], b));
            s.at[i] = (cj.0 - a.0 / 2, cj.1 - a.1 / 2, cj.2 - a.2 / 2);
            s.at[j] = (ci.0 - b.0 / 2, ci.1 - b.1 / 2, ci.2 - b.2 / 2);
        } else {
            let reach = 1 + (24.0 * (1.0 - t).powi(2)) as i32;
            match rng.below(10) {
                0 | 1 if !matches!(items[i].rule, Rule::Screen(..)) => {
                    let old = s.shape(i).size;
                    s.turn[i] = rng.below(8);
                    let new = s.shape(i).size;
                    s.at[i] = add(
                        s.at[i],
                        (
                            (old.0 - new.0) / 2,
                            (old.1 - new.1) / 2,
                            (old.2 - new.2) / 2,
                        ),
                    );
                }
                // Against a side of another one.
                2 if i != j => {
                    let (a, b) = (s.shape(i).size, s.shape(j).size);
                    let q = s.at[j];
                    let gap = 2;
                    match rng.below(6) {
                        0 => s.at[i].0 = q.0 - a.0 - gap,
                        1 => s.at[i].0 = q.0 + b.0 + gap,
                        2 => s.at[i].1 = q.1 - a.1 - gap,
                        3 => s.at[i].1 = q.1 + b.1 + gap,
                        4 => s.at[i].2 = q.2 - a.2 - gap,
                        _ => s.at[i].2 = q.2 + b.2 + gap,
                    }
                }
                3..=5 => match rng.below(3) {
                    0 => s.at[i].0 += rng.within(reach),
                    1 => s.at[i].1 += rng.within(reach),
                    _ => s.at[i].2 += rng.within(reach),
                },
                _ => {
                    let d = (rng.within(reach), rng.within(reach), rng.within(reach));
                    s.at[i] = add(s.at[i], d);
                }
            }
        }
        let after = (s.at[i], s.turn[i], s.at[j], s.turn[j]);
        let set = |s: &mut Search, to: (P3, usize, P3, usize)| {
            (s.at[i], s.turn[i]) = (to.0, to.1);
            if swap {
                (s.at[j], s.turn[j]) = (to.2, to.3);
            }
        };
        if !moved.iter().all(|&m| s.inside(m)) {
            set(&mut s, before);
            continue;
        }
        let new_shape = s.lengths(moved) + s.frame();
        let luck = -heat * rng.unit().max(1e-12).ln();
        set(&mut s, before);
        let old_hits: f64 = moved.iter().map(|&m| s.collisions(m, true, f64::MAX)).sum();
        // How many collisions the new state may have. Most moves fail here already.
        let room = (old_shape + luck - new_shape) / clash + old_hits;
        if room < 0.0 {
            continue;
        }
        moved.iter().for_each(|&m| s.put(m, false));
        set(&mut s, after);
        let mut hits = s.collisions(i, false, room);
        if swap && hits <= room {
            s.put(i, true);
            hits += s.collisions(j, false, room);
            s.put(i, false);
        }
        if hits > room {
            set(&mut s, before);
        }
        moved.iter().for_each(|&m| s.put(m, true));
    }
    for i in 0..n {
        if s.collisions(i, true, f64::MAX) > 0.0 {
            return None;
        }
    }
    let all: Vec<usize> = (0..n).collect();
    let (lo, hi) = s.bounds();
    let d = add(hi, neg(lo));
    Some(Plan {
        places: (0..n)
            .map(|i| Place {
                flip: Flip::of(s.turn[i] as u8),
                at: add(scale(add(s.at[i], neg(lo)), CELL), (0, s.shape(i).lift, 0)),
            })
            .collect(),
        cost: s.frame() + s.lengths(&all),
        volume: (d.0 * d.1 * d.2) as u64 * (CELL * CELL * CELL) as u64,
    })
}

/// Tiles and links, ready to be placed from any number of seeds.
pub struct Puzzle<'a> {
    items: &'a [Item<'a>],
    links: &'a [Link],
    shapes: Vec<Vec<Shape>>,
}

impl<'a> Puzzle<'a> {
    /// `clearance` is the free space around tiles in cells.
    pub fn new(items: &'a [Item<'a>], links: &'a [Link], clearance: i32) -> Self {
        let shapes = std::thread::scope(|scope| {
            let shapes = |item| {
                (0..8)
                    .map(|c| shape(item, Flip::of(c), clearance))
                    .collect()
            };
            let all: Vec<_> = items
                .iter()
                .map(|i| scope.spawn(move || shapes(i)))
                .collect();
            all.into_iter()
                .map(|s| s.join().expect("a shape"))
                .collect()
        });
        Self {
            items,
            links,
            shapes,
        }
    }

    /// The plan of one seed after `steps` moves, or `None` if tiles still collide.
    pub fn solve(&self, seed: u64, steps: usize) -> Option<Plan> {
        anneal(self.items, &self.shapes, self.links, seed, steps)
    }
}
