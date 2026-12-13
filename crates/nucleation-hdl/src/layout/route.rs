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
    collections::{BTreeSet, BinaryHeap, HashMap, HashSet, VecDeque},
    hash::{BuildHasherDefault, Hasher},
};

/// Compact deterministic non-cryptographic hasher for integer lattice keys.
#[derive(Default)]
struct FastHasher(u64);
impl Hasher for FastHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = self.0.rotate_left(5) ^ u64::from(b);
            self.0 = self.0.wrapping_mul(0x517c_c1b7_2722_0a95);
        }
    }
    #[inline]
    fn write_i32(&mut self, i: i32) {
        self.0 = (self.0.rotate_left(5) ^ (i as u32 as u64)).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.0 = (self.0.rotate_left(5) ^ u64::from(i)).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
}
type FastMap<K, V> = HashMap<K, V, BuildHasherDefault<FastHasher>>;
type FastSet<K> = HashSet<K, BuildHasherDefault<FastHasher>>;

const FIXED: u32 = u32::MAX;
const FLAT: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
const PORT_KEEPOUT_PENALTY: i32 = 12;
const HISTORY_WEIGHT: i32 = 16;
const CONFLICT_PENALTY: i32 = 50;
const REP_BRANCH_BIAS: i32 = 8;
const STAIR_BRANCH_BIAS: i32 = 2;
const MAX_NET_RIPS: u8 = 2;

#[derive(Default)]
pub(super) struct Space {
    /// Maps occupied lattice voxel to FIXED (gates/ports/escapes) or owning net_id.
    occupied: FastMap<Point, u32>,
    /// Maps blocked (voxel, dx, dz) direction to FIXED or owning net_id.
    dirs: FastMap<(Point, i32, i32), u32>,
    /// Maps stair/edge double-midpoint to owning net_id.
    midpoints: FastMap<Point, u32>,
    escapes: FastMap<Point, Point>,
    port_mouths: FastMap<Point, Vec<u32>>,
    history: FastMap<Point, u16>,
}

#[derive(Default)]
pub(super) struct Net {
    pub source: Option<(Point, u8)>,
    pub sinks: Vec<Point>,
}

// Position, consecutive stairs, remaining dust strength and estimated depth.
type Tap = (Point, u8, i8, u8);
type PartialRoute = (Vec<Tap>, Point, Vec<(Point, Point)>);

struct RoutedNet {
    source: Point,
    strength: u8,
    sinks: Vec<Point>,
    /// All edges for block emission (including escape edges).
    all_edges: Vec<(Point, Point)>,
    /// Lattice edges registered in Space (excluding fixed escape edges).
    wire_edges: Vec<(Point, Point)>,
}

#[inline]
fn distance(a: Point, b: Point) -> i32 {
    let flat = (a.0 - b.0).abs() + (a.2 - b.2).abs();
    let dy = (a.1 - b.1).abs();
    flat.max(dy + dy.saturating_sub(1) / 4)
}

#[inline]
fn heuristic(a: Point, b: Point) -> i32 {
    let flat = (a.0 - b.0).abs() + (a.2 - b.2).abs();
    let dy = (a.1 - b.1).abs();
    let steps = flat.max(dy + dy.saturating_sub(1) / 4);
    13 * steps + 2 * dy
}

impl Space {
    pub fn reserve(&mut self, lo: Point, hi: Point) {
        for x in lo.0..=hi.0 {
            for y in lo.1..=hi.1 {
                for z in lo.2..=hi.2 {
                    self.occupied.insert((x, y, z), FIXED);
                }
            }
        }
    }

    pub fn port(&mut self, p: Point, inside: Point) {
        self.occupied.insert(p, FIXED);
        self.dirs.insert((p, inside.0, inside.2), FIXED);
    }

    pub fn escape(&mut self, p: Point, dx: i32) {
        let exit = offset(p, (dx, 0, 0));
        self.occupied.insert(exit, FIXED);
        self.dirs.insert((exit, -dx, 0), FIXED);
        self.escapes.insert(p, exit);
    }

    /// Record soft port-clearance keepout voxels around tightly packed ports
    /// so early nets avoid choking off unrouted neighboring ports.
    fn register_port_keepouts(&mut self, jobs: &[(String, Net)]) {
        if !self.escapes.is_empty() {
            return;
        }
        for (idx, (_, net)) in jobs.iter().enumerate() {
            let net_id = idx as u32;
            let terminals = net
                .source
                .map(|(p, _)| p)
                .into_iter()
                .chain(net.sinks.iter().copied());
            for p in terminals {
                let mut open = [None; 4];
                let mut count = 0usize;
                for (dx, dz) in FLAT {
                    if self.dirs.contains_key(&(p, dx, dz)) {
                        continue;
                    }
                    let q = offset(p, (dx, 0, dz));
                    if q.0 >= 1
                        && !self.occupied.contains_key(&q)
                        && !self.dirs.contains_key(&(q, -dx, -dz))
                    {
                        open[count] = Some(q);
                        count += 1;
                    }
                }
                if count > 0 && count <= 2 {
                    for q in open.into_iter().take(count).flatten() {
                        let owners = self.port_mouths.entry(q).or_default();
                        if !owners.contains(&net_id) {
                            owners.push(net_id);
                        }
                    }
                }
            }
        }
    }

    fn goal_can_escape(
        &self,
        tree: &[Tap],
        goal: Point,
        limit: usize,
        ignore_other_wires: bool,
        net_id: u32,
    ) -> bool {
        let mut queue = VecDeque::new();
        let mut seen = FastSet::default();
        queue.push_back(goal);
        seen.insert(goal);
        let blocked_owner = |owner: Option<&u32>| -> bool {
            match owner {
                None => false,
                Some(_) if !ignore_other_wires => true,
                Some(&o) => o == FIXED || o == net_id,
            }
        };
        while let Some(cur) = queue.pop_front() {
            for (rx, rz) in FLAT {
                if blocked_owner(self.dirs.get(&(cur, rx, rz))) {
                    continue;
                }
                for ry in [0, 1, -1] {
                    let p = offset(cur, (rx, ry, rz));
                    if p.0 < 1
                        || blocked_owner(self.dirs.get(&(p, -rx, -rz)))
                        || blocked_owner(self.midpoints.get(&offset(p, cur)))
                    {
                        continue;
                    }
                    if tree.iter().any(|&(t, _, _, _)| t == p) {
                        return true;
                    }
                    if blocked_owner(self.occupied.get(&p)) {
                        continue;
                    }
                    if seen.insert(p) {
                        if seen.len() >= limit {
                            return true;
                        }
                        queue.push_back(p);
                    }
                }
            }
        }
        false
    }

    fn path(&self, net_id: u32, tree: &[Tap], goal: Point) -> Option<Vec<Point>> {
        if !self.goal_can_escape(tree, goal, 2, false, net_id) {
            return None;
        }
        if let Some(p) = self.search(net_id, tree, goal, false, false) {
            return Some(p);
        }
        if !self.goal_can_escape(tree, goal, 48, false, net_id) {
            return None;
        }
        self.search(net_id, tree, goal, true, false)
    }

    fn ghost_path(&self, net_id: u32, tree: &[Tap], goal: Point) -> Option<Vec<Point>> {
        if !self.goal_can_escape(tree, goal, 48, true, net_id) {
            return None;
        }
        self.search(net_id, tree, goal, false, true)
            .or_else(|| self.search(net_id, tree, goal, true, true))
    }

    fn search(
        &self,
        net_id: u32,
        tree: &[Tap],
        goal: Point,
        detailed: bool,
        allow_conflict: bool,
    ) -> Option<Vec<Point>> {
        let mut queue = BinaryHeap::new();
        let mut seen = FastMap::default();
        let mut paths = Vec::new();
        let has_history = !self.history.is_empty();
        let rep_bias = if allow_conflict || has_history {
            4
        } else {
            REP_BRANCH_BIAS
        };
        for &(p, n, _rem, depth) in tree {
            let index = paths.len();
            paths.push((p, index));
            let init_cost = rep_bias * i32::from(depth) + STAIR_BRANCH_BIAS * i32::from(n);
            queue.push(Reverse((
                init_cost + heuristic(p, goal),
                init_cost,
                p,
                n,
                0,
                0,
                index,
            )));
        }
        let mut budget = if allow_conflict {
            if detailed {
                2000
            } else {
                800
            }
        } else if self.escapes.is_empty() {
            if detailed {
                3500
            } else {
                550
            }
        } else if detailed {
            30_000
        } else {
            4000
        };
        let has_keepout = !allow_conflict && !self.port_mouths.is_empty();
        while let Some(Reverse((_, cost, p, stairs, hx, hz, index))) = queue.pop() {
            let key = if detailed {
                (p, stairs, hx, hz)
            } else {
                (p, stairs, 0, 0)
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
                if p.0 + dx == prev.0 && p.2 + dz == prev.2 {
                    continue;
                }
                let dir_out_conflict = match self.dirs.get(&(p, dx, dz)) {
                    None => false,
                    Some(&owner) if allow_conflict && owner != FIXED && owner != net_id => true,
                    _ => continue,
                };
                for dy in [0, 1, -1] {
                    let chain = if dy == 0 { 0 } else { stairs + 1 };
                    if chain > 4 {
                        continue;
                    }
                    let q = offset(p, (dx, dy, dz));
                    if q.0 < 1 {
                        continue;
                    }
                    let mut conflict = dir_out_conflict;
                    if q != goal {
                        match self.occupied.get(&q) {
                            None => {}
                            Some(&owner) if allow_conflict && owner != FIXED && owner != net_id => {
                                conflict = true
                            }
                            _ => continue,
                        }
                    }
                    match self.dirs.get(&(q, -dx, -dz)) {
                        None => {}
                        Some(&owner) if allow_conflict && owner != FIXED && owner != net_id => {
                            conflict = true
                        }
                        _ => continue,
                    }
                    match self.midpoints.get(&offset(p, q)) {
                        None => {}
                        Some(&owner) if allow_conflict && owner != net_id => conflict = true,
                        _ => continue,
                    }
                    let turn = prev != p && (dx != p.0 - prev.0 || dz != p.2 - prev.2);
                    let mut extra = if conflict { CONFLICT_PENALTY } else { 0 };
                    if q != goal {
                        if has_history {
                            if let Some(&h) = self.history.get(&q) {
                                extra += HISTORY_WEIGHT * i32::from(h);
                            }
                        }
                        if has_keepout {
                            if let Some(owners) = self.port_mouths.get(&q) {
                                if owners.iter().any(|&o| o != net_id) {
                                    extra += PORT_KEEPOUT_PENALTY;
                                }
                            }
                        }
                    }
                    let next = cost + 10 + 2 * i32::from(dy != 0) + i32::from(turn) + extra;
                    let id = if detailed {
                        (q, chain, dx, dz)
                    } else {
                        (q, chain, 0, 0)
                    };
                    if seen.get(&id).is_some_and(|&old| old <= next) {
                        continue;
                    }
                    let next_index = paths.len();
                    paths.push((q, index));
                    queue.push(Reverse((
                        next + heuristic(q, goal),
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

    fn commit_edge(&mut self, net_id: u32, p: Point, q: Point, goal: Point) -> bool {
        let (dx, dz) = (q.0 - p.0, q.2 - p.2);
        if (q != goal && self.occupied.contains_key(&q))
            || self.midpoints.contains_key(&offset(p, q))
            || self.dirs.contains_key(&(p, dx, dz))
            || self.dirs.contains_key(&(q, -dx, -dz))
        {
            return false;
        }
        self.midpoints.insert(offset(p, q), net_id);
        self.dirs.insert((p, dx, dz), net_id);
        self.dirs.insert((q, -dx, -dz), net_id);
        self.occupied.entry(q).or_insert(net_id);
        true
    }

    fn ripup_edges(&mut self, net_id: u32, edges: &[(Point, Point)]) {
        for &(p, q) in edges {
            let (dx, dz) = (q.0 - p.0, q.2 - p.2);
            if self.midpoints.get(&offset(p, q)) == Some(&net_id) {
                self.midpoints.remove(&offset(p, q));
            }
            if self.dirs.get(&(p, dx, dz)) == Some(&net_id) {
                self.dirs.remove(&(p, dx, dz));
            }
            if self.dirs.get(&(q, -dx, -dz)) == Some(&net_id) {
                self.dirs.remove(&(q, -dx, -dz));
            }
            if self.occupied.get(&q) == Some(&net_id) {
                self.occupied.remove(&q);
            }
        }
    }

    fn try_route_net(
        &mut self,
        net_id: u32,
        label: &str,
        net: &Net,
    ) -> Result<RoutedNet, (HdlError, Option<PartialRoute>)> {
        let (source, strength) = net.source.ok_or_else(|| {
            (
                HdlError::Layout(format!("missing source for {label}")),
                None,
            )
        })?;
        let init_rem = (strength as i8) - 1;
        let mut tree = vec![(source, 4 - (strength - 2) / 3, init_rem, 0u8)];
        let mut all_edges = Vec::new();
        let mut wire_edges = Vec::new();
        if let Some(&exit) = self.escapes.get(&source) {
            tree = vec![(exit, 0, (init_rem - 3).max(0), 0u8)];
            all_edges.push((source, exit));
        }
        let mut todo = net.sinks.clone();
        while !todo.is_empty() {
            let (i, _) = todo
                .iter()
                .enumerate()
                .min_by_key(|(_, g)| {
                    let d_tree = tree
                        .iter()
                        .map(|&(p, n, _, depth)| {
                            10 * distance(p, **g)
                                + REP_BRANCH_BIAS * i32::from(depth)
                                + STAIR_BRANCH_BIAS * i32::from(n)
                        })
                        .min()
                        .unwrap();
                    (d_tree, distance(source, **g))
                })
                .unwrap();
            let sink = todo.swap_remove(i);
            let goal = self.escapes.get(&sink).copied().unwrap_or(sink);
            let Some(path) = self.path(net_id, &tree, goal) else {
                return Err((
                    HdlError::Layout(format!("no 3D route for {label} to {goal:?}")),
                    Some((tree, goal, wire_edges)),
                ));
            };
            let &(_, mut stairs, mut rem, mut depth) =
                tree.iter().find(|&&(p, _, _, _)| p == path[0]).unwrap();
            for pair in path.windows(2) {
                let (p, q) = (pair[0], pair[1]);
                if !self.commit_edge(net_id, p, q, goal) {
                    self.ripup_edges(net_id, &wire_edges);
                    return Err((
                        HdlError::Layout(format!("route doubles back on {label}")),
                        None,
                    ));
                }
                if p.1 == q.1 {
                    stairs = 0;
                    if rem < 4 {
                        rem = 14;
                        depth = depth.saturating_add(1);
                    } else {
                        rem -= 3;
                    }
                } else {
                    stairs += 1;
                    if rem < 4 {
                        rem = 11;
                        depth = depth.saturating_add(1);
                    } else {
                        rem -= 3;
                    }
                }
                tree.push((q, stairs, rem, depth));
                all_edges.push((p, q));
                wire_edges.push((p, q));
            }
            if goal != sink {
                all_edges.push((goal, sink));
            }
        }
        Ok(RoutedNet {
            source,
            strength,
            sinks: net.sinks.clone(),
            all_edges,
            wire_edges,
        })
    }

    pub fn route_all(
        &mut self,
        build: &mut Build,
        jobs: &[(String, Net)],
    ) -> Result<HashMap<Point, u32>, HdlError> {
        self.register_port_keepouts(jobs);
        let max_reroutes: u32 = if self.escapes.is_empty() { 10 } else { 8 };
        let mut routed: Vec<Option<RoutedNet>> = (0..jobs.len()).map(|_| None).collect();
        let mut rip_count = vec![0u8; jobs.len()];
        let mut total_reroutes = 0u32;
        let mut pending: VecDeque<usize> = (0..jobs.len()).collect();

        while let Some(idx) = pending.pop_front() {
            if routed[idx].is_some() {
                continue;
            }
            let net_id = idx as u32;
            let (label, net) = &jobs[idx];
            match self.try_route_net(net_id, label, net) {
                Ok(rn) => {
                    routed[idx] = Some(rn);
                }
                Err((err, None)) => return Err(err),
                Err((err, Some((tree, goal, partial_edges)))) => {
                    if total_reroutes >= max_reroutes {
                        self.ripup_edges(net_id, &partial_edges);
                        return Err(err);
                    }
                    let ghost = self.ghost_path(net_id, &tree, goal);
                    self.ripup_edges(net_id, &partial_edges);
                    let Some(ghost) = ghost else {
                        return Err(err);
                    };
                    let mut blockers = BTreeSet::new();
                    for pair in ghost.windows(2) {
                        let (p, q) = (pair[0], pair[1]);
                        let (dx, dz) = (q.0 - p.0, q.2 - p.2);
                        let mut hit = false;
                        if q != goal {
                            if let Some(&o) = self.occupied.get(&q) {
                                if o != FIXED && o != net_id {
                                    blockers.insert(o as usize);
                                    hit = true;
                                }
                            }
                        }
                        if let Some(&o) = self.midpoints.get(&offset(p, q)) {
                            if o != net_id {
                                blockers.insert(o as usize);
                                hit = true;
                            }
                        }
                        if let Some(&o) = self.dirs.get(&(p, dx, dz)) {
                            if o != FIXED && o != net_id {
                                blockers.insert(o as usize);
                                hit = true;
                            }
                        }
                        if let Some(&o) = self.dirs.get(&(q, -dx, -dz)) {
                            if o != FIXED && o != net_id {
                                blockers.insert(o as usize);
                                hit = true;
                            }
                        }
                        if hit {
                            *self.history.entry(q).or_insert(0) += 1;
                            *self.history.entry(p).or_insert(0) += 1;
                        }
                    }
                    if blockers.is_empty() || blockers.iter().any(|&b| rip_count[b] >= MAX_NET_RIPS)
                    {
                        return Err(err);
                    }
                    for &b in &blockers {
                        if let Some(rn) = routed[b].take() {
                            self.ripup_edges(b as u32, &rn.wire_edges);
                        }
                        rip_count[b] += 1;
                    }
                    total_reroutes += 1;
                    for &b in blockers.iter().rev() {
                        pending.push_front(b);
                    }
                    pending.push_front(idx);
                }
            }
        }

        let mut delays = HashMap::new();
        for (idx, rn) in routed.into_iter().enumerate() {
            let rn = rn.unwrap();
            emit_net(build, &jobs[idx].0, &rn, &mut delays)?;
        }
        Ok(delays)
    }
}

fn emit_net(
    build: &mut Build,
    label: &str,
    rn: &RoutedNet,
    delays: &mut HashMap<Point, u32>,
) -> Result<(), HdlError> {
    let mut need = rn.sinks.iter().map(|&p| (p, 1)).collect::<FastMap<_, _>>();
    for &(p, q) in rn.all_edges.iter().rev() {
        let n = if p.1 == q.1 {
            1
        } else {
            3 + need.get(&q).copied().unwrap_or(0)
        };
        let a = need.entry(p).or_insert(0);
        *a = n.max(*a);
    }
    let mut available = FastMap::default();
    delays.insert(rn.source, 0);
    available.insert(rn.source, rn.strength as i32 - 1);
    dust(build, scale(rn.source), label, None)?;
    for &(p, q) in &rn.all_edges {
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
        delays.insert(q, delays[&p] + u32::from(refresh));
        available.insert(q, remaining);
    }
    Ok(())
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
