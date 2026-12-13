//! Each lattice edge represents three blocks, either flat or a staircase.
//! Branches grow from previously routed parts of the same net. Repeaters
//! are selected after the tree is complete so all downstream taps count.
use super::{offset, put, scale, Point};
use crate::{
    pla::{repeater, DUST},
    Build, HdlError,
};
use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashMap, HashSet},
};

#[derive(Default)]
pub(super) struct Space {
    occupied: HashSet<Point>,
    escapes: HashMap<Point, Point>,
    midpoints: HashSet<Point>,
    dirs: HashSet<(Point, i32, i32)>,
}
#[derive(Default)]
pub(super) struct Net {
    pub source: Option<(Point, u8)>,
    pub sinks: Vec<Point>,
}
const FLAT: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
fn distance(a: Point, b: Point) -> i32 {
    ((a.0 - b.0).abs() + (a.2 - b.2).abs()).max((a.1 - b.1).abs())
}
impl Space {
    pub fn reserve(&mut self, lo: Point, hi: Point) {
        for x in lo.0..=hi.0 {
            for y in lo.1..=hi.1 {
                for z in lo.2..=hi.2 {
                    self.occupied.insert((x, y, z));
                }
            }
        }
    }
    pub fn port(&mut self, p: Point, inside: Point) {
        self.occupied.insert(p);
        self.dirs.insert((p, inside.0, inside.2));
    }

    pub fn escape(&mut self, p: Point, dx: i32) {
        let exit = offset(p, (dx, 0, 0));
        self.occupied.insert(exit);
        self.dirs.insert((exit, -dx, 0));
        self.escapes.insert(p, exit);
    }
    fn path(&self, tree: &[(Point, u8)], goal: Point) -> Option<Vec<Point>> {
        // A position-only search is cheap in open space. In a tight
        // channel arrival direction and stair budget can decide feasibility.
        self.search(tree, goal, false)
            .or_else(|| self.search(tree, goal, true))
    }
    fn search(&self, tree: &[(Point, u8)], goal: Point, detailed: bool) -> Option<Vec<Point>> {
        let mut queue = BinaryHeap::new();
        let mut seen = HashMap::new();
        // Immutable predecessor records preserve the path's actual
        // stair length when weighted A* reopens a site at lower cost.
        let mut paths = Vec::new();
        for &(p, n) in tree {
            let index = paths.len();
            paths.push((p, index));
            queue.push(Reverse((distance(p, goal) * 13, 0, p, n, 0, 0, index)));
        }
        // Abandon boxed-in terminals early on dense attempts. The
        // relaxed layout with reserved exits gets the full search.
        let mut budget = if self.escapes.is_empty() {
            if detailed {
                4000
            } else {
                1500
            }
        } else {
            30_000
        };
        while let Some(Reverse((_, cost, p, stairs, hx, hz, index))) = queue.pop() {
            let key = if detailed {
                (p, stairs, hx, hz)
            } else {
                (p, 0, 0, 0)
            };
            if seen.get(&key).is_some_and(|&old| old <= cost) {
                continue;
            }
            seen.insert(key, cost);
            let prev = paths[paths[index].1].0;
            if p == goal {
                let mut path = Vec::new();
                let mut at = index;
                loop {
                    let (pt, parent) = paths[at];
                    path.push(pt);
                    if parent == at {
                        break;
                    }
                    at = parent;
                }
                path.reverse();
                return Some(path);
            }
            budget -= 1;
            if budget == 0 {
                break;
            }
            for (dx, dz) in FLAT {
                if self.dirs.contains(&(p, dx, dz)) || (p.0 + dx == prev.0 && p.2 + dz == prev.2) {
                    continue;
                }
                for dy in [0, 1, -1] {
                    let chain = if dy == 0 { 0 } else { stairs + 1 };
                    if chain > 4 {
                        continue;
                    }
                    let q = offset(p, (dx, dy, dz));
                    if q.0 < 1
                        || (q != goal && self.occupied.contains(&q))
                        || self.dirs.contains(&(q, -dx, -dz))
                        || self.midpoints.contains(&offset(p, q))
                    {
                        continue;
                    }
                    let turn = prev != p && (dx != p.0 - prev.0 || dz != p.2 - prev.2);
                    let next = cost + 10 + 2 * i32::from(dy != 0) + i32::from(turn);
                    let id = if detailed {
                        (q, chain, dx, dz)
                    } else {
                        (q, 0, 0, 0)
                    };
                    if seen.get(&id).is_some_and(|&old| old <= next) {
                        continue;
                    }
                    let next_index = paths.len();
                    paths.push((q, index));
                    queue.push(Reverse((
                        next + 13 * distance(q, goal),
                        next,
                        q,
                        chain,
                        dx,
                        dz,
                        next_index,
                    )));
                }
            }
        }
        None
    }

    pub fn route(&mut self, build: &mut Build, label: &str, net: &Net) -> Result<(), HdlError> {
        let (source, strength) = net
            .source
            .ok_or_else(|| HdlError::Layout(format!("missing source for {label}")))?;
        // A gate can drive the first dust below full strength. Model the
        // missing stair allowance until the first flat refresh. One final
        // step must remain for a direct lead into a torch support.
        let mut tree = vec![(source, 4 - (strength - 2) / 3)];
        let mut edges = Vec::new();
        if let Some(&exit) = self.escapes.get(&source) {
            tree = vec![(exit, 0)];
            edges.push((source, exit));
        }
        let mut todo = net.sinks.clone();
        while !todo.is_empty() {
            let (i, _) = todo
                .iter()
                .enumerate()
                .min_by_key(|(_, g)| tree.iter().map(|(p, _)| distance(*p, **g)).min())
                .unwrap();
            let sink = todo.swap_remove(i);
            let goal = self.escapes.get(&sink).copied().unwrap_or(sink);
            let path = self
                .path(&tree, goal)
                .ok_or_else(|| HdlError::Layout(format!("no 3D route for {label} to {goal:?}")))?;
            let mut stairs = tree.iter().find(|(p, _)| *p == path[0]).unwrap().1;
            for pair in path.windows(2) {
                let (p, q) = (pair[0], pair[1]);
                let (dx, dz) = (q.0 - p.0, q.2 - p.2);
                if (q != goal && self.occupied.contains(&q))
                    || !self.midpoints.insert(offset(p, q))
                    || !self.dirs.insert((p, dx, dz))
                    || !self.dirs.insert((q, -dx, -dz))
                {
                    return Err(HdlError::Layout(format!("route doubles back on {label}")));
                }
                self.occupied.insert(q);
                stairs = if p.1 == q.1 { 0 } else { stairs + 1 };
                tree.push((q, stairs));
                edges.push((p, q));
            }
            if goal != sink {
                edges.push((goal, sink));
            }
        }
        // A flat edge can refresh at its second block. Four full stairs
        // plus one dust before the next repeater still fit in strength 15.
        let mut need = net.sinks.iter().map(|&p| (p, 1)).collect::<HashMap<_, _>>();
        for &(p, q) in edges.iter().rev() {
            let n = if p.1 == q.1 {
                1
            } else {
                3 + need.get(&q).copied().unwrap_or(0)
            };
            let a = need.entry(p).or_insert(0);
            *a = n.max(*a);
        }
        let mut available = HashMap::from([(source, strength as i32 - 1)]);
        dust(build, scale(source), label, None)?;
        for (p, q) in edges {
            let mut remaining = available[&p];
            let step = (q.0 - p.0, q.1 - p.1, q.2 - p.2);
            let refresh = p.1 == q.1 && remaining < 3 + need.get(&q).copied().unwrap_or(0);
            for i in 1..=3 {
                let pos = offset(scale(p), (i * step.0, i * step.1, i * step.2));
                let rep = if refresh && i == 2 {
                    remaining = 15;
                    Some(match (step.0, step.2) {
                        (1, 0) => "west",
                        (-1, 0) => "east",
                        (0, 1) => "north",
                        _ => "south",
                    })
                } else {
                    remaining -= 1;
                    if remaining < 0 {
                        return Err(HdlError::Layout(format!(
                            "exhausted redstone strength on {label}"
                        )));
                    }
                    None
                };
                dust(build, pos, label, rep)?;
            }
            available.insert(q, remaining);
        }
        Ok(())
    }
}
fn dust(b: &mut Build, p: Point, net: &str, rep: Option<&str>) -> Result<(), HdlError> {
    put(b, offset(p, (0, -1, 0)), "minecraft:light_gray_concrete")?;
    if let Some(facing) = rep {
        put(b, p, &repeater(facing))
    } else {
        b.labels.insert(p, net.to_owned());
        put(b, p, DUST)
    }
}
