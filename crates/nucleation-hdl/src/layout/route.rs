//! Lattice edges span three horizontal blocks and rise by up to three.
//! Branches grow from previously routed parts of the same net. Repeaters
//! are selected after the tree is complete so all downstream taps count.
use super::{offset, put, Grid, Point};
use crate::{
    pla::{repeater, DUST},
    Build, HdlError,
};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, BinaryHeap, HashMap, HashSet, VecDeque},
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
pub(crate) struct Space {
    /// Last accessible X coordinate, immediately inside the rear lever wall.
    pub(super) rear: Option<i32>,
    pub(super) grid: Grid,
    /// Clock net ID for the packed, timing-driven placement.
    pub(super) timed_clock: Option<u32>,
    pub(super) early_clock: bool,
    /// Maps occupied lattice voxel to FIXED (gates/ports/escapes) or owning net_id.
    occupied: FastMap<Point, u32>,
    /// Maps blocked (voxel, dx, dz) direction to FIXED or owning net_id.
    dirs: FastMap<(Point, i32, i32), u32>,
    /// Maps stair/edge double-midpoint to owning net_id.
    midpoints: FastMap<Point, u32>,
    /// Starting a descending wire requires a conductive block underneath it.
    glass_supports: FastSet<Point>,
    /// Sinks that feed directly into a repeater (power >= 1 suffices).
    weak_sinks: FastSet<Point>,
    escapes: FastMap<Point, Point>,
    port_mouths: FastMap<Point, Vec<u32>>,
    history: FastMap<Point, u16>,
    /// Pre-reserved bus tracks survive rip-up of either end of the route.
    trunks: BTreeMap<String, Trunk>,
}

#[derive(Clone, Copy)]
struct Trunk {
    start: Point,
    finish: Point,
    // Shift interior vertices sideways within the protected channel.
    inset: i32,
}

impl Trunk {
    fn shift(self, (x, y, z): Point) -> i32 {
        let (tx, ty, a) = self.start;
        let b = self.finish.2;
        if x == tx && y == ty && a.min(b) < z && z < a.max(b) {
            self.inset
        } else {
            0
        }
    }

    fn edges(self) -> impl Iterator<Item = (Point, Point)> {
        let step = (
            (self.finish.0 - self.start.0).signum(),
            0,
            (self.finish.2 - self.start.2).signum(),
        );
        let mut p = self.start;
        std::iter::from_fn(move || {
            if p == self.finish {
                return None;
            }
            let edge = (p, offset(p, step));
            p = edge.1;
            Some(edge)
        })
    }
}

#[derive(Default)]
pub(crate) struct Net {
    pub source: Option<(Point, u8)>,
    pub sinks: Vec<Point>,
}

// Position, consecutive stairs, remaining dust strength and estimated depth.
type Tap = (Point, u8, i8, u8);
type PartialRoute = (Vec<Tap>, Point, Vec<(Point, Point)>);

// Heuristic only. emit_net calculates the actual repeater sites and delays
// after all branches have been joined.
fn advance((p, stairs, rem, depth): Tap, q: Point) -> Tap {
    let flat = p.1 == q.1;
    let chain = if flat { 0 } else { stairs + 1 };
    if rem >= 3 {
        (q, chain, rem - 3, depth)
    } else {
        let next_rem = if flat {
            // Repeaters at i = 1, 2, or 3 leave available 13, 14, or 15.
            13 + rem.clamp(0, 2)
        } else {
            11
        };
        (q, chain, next_rem, depth.saturating_add(1))
    }
}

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

fn is_torch(state: &str) -> bool {
    matches!(
        state.split('[').next(),
        Some("minecraft:redstone_wall_torch" | "minecraft:redstone_torch")
    )
}

impl Space {
    /// Confine the wiring between fixed cells to a two-block-pitch
    /// channel of the given depth in routing lattice units.
    #[allow(dead_code)]
    pub(crate) fn channel(depth: i32) -> Self {
        let mut space = Self::new(Grid::Stacked);
        space.rear = Some(depth);
        space
    }

    pub(super) fn new(grid: Grid) -> Self {
        Self {
            grid,
            ..Self::default()
        }
    }

    // A rear bank of data inputs leaves less depth for fanout trees.
    // Prefer a nearby early tap even if it adds two lattice edges. A
    // rip-up can still relax the bias to recover congested routes.
    fn branch_bias(&self, net_id: u32) -> i32 {
        // Clock skew has a hard trim limit. Long data paths benefit
        // from an earlier branch too, with less pressure on congestion.
        if self.early_clock && self.timed_clock == Some(net_id) {
            32
        } else if self.rear.is_some() || self.timed_clock == Some(net_id) {
            24
        } else if self.timed_clock.is_some() {
            16
        } else {
            REP_BRANCH_BIAS
        }
    }

    /// A ramp directly above another masks the wire's diagonal link.
    /// Double-midpoint keys are two apart for successive levels.
    fn blocked_ramp(&self, p: Point, q: Point) -> bool {
        if self.grid == Grid::Standard || p.1 == q.1 {
            return false;
        }
        let m = offset(p, q);
        (q.1 < p.1 && self.glass_supports.contains(&p))
            || [2, -2]
                .into_iter()
                .any(|d| self.midpoints.contains_key(&offset(m, (0, d, 0))))
    }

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

    /// Mark a sink whose inward port is a repeater so power >= 1 suffices.
    pub fn weak_sink(&mut self, p: Point) {
        self.weak_sinks.insert(p);
    }

    pub fn escape(&mut self, p: Point, dx: i32) {
        let exit = offset(p, (dx, 0, 0));
        self.occupied.insert(exit, FIXED);
        self.dirs.insert((exit, -dx, 0), FIXED);
        self.escapes.insert(p, exit);
    }

    /// Require all paths of a net to traverse the same flat, straight run.
    /// Call after registering ports and escapes. Reserve both ends, including
    /// their inward directions so a staircase cannot short across a turn.
    /// For Z tracks in a protected channel, inset may shift the interior
    /// one block along X. The caller reserves the surrounding channel.
    pub fn trunk(
        &mut self,
        label: &str,
        start: Point,
        finish: Point,
        inset: i32,
    ) -> Result<(), HdlError> {
        if self.trunks.contains_key(label) {
            return Err(HdlError::Layout(format!("duplicate trunk for {label}")));
        }
        if !(-1..=1).contains(&inset)
            || (inset != 0 && (start.0 != finish.0 || start.2.abs_diff(finish.2) < 3))
            || start.1 != finish.1
            || (start.0 == finish.0) == (start.2 == finish.2)
            || [start, finish]
                .iter()
                .any(|&(x, y, z)| x < 1 || [x, y, z].iter().any(|a| a.checked_mul(3).is_none()))
        {
            return Err(HdlError::Layout(format!(
                "invalid straight trunk for {label}"
            )));
        }

        // Validate the entire run before mutating Space. At this point each
        // blocked direction has an occupied endpoint.
        let trunk = Trunk {
            start,
            finish,
            inset,
        };
        for (p, q) in trunk.edges() {
            if self.occupied.contains_key(&p)
                || self.occupied.contains_key(&q)
                || self.midpoints.contains_key(&offset(p, q))
            {
                return Err(HdlError::Layout(format!(
                    "blocked trunk for {label} on {p:?} to {q:?}"
                )));
            }
        }
        self.occupied.insert(start, FIXED);
        for (p, q) in trunk.edges() {
            let ok = self.commit_edge(FIXED, p, q, q);
            debug_assert!(ok);
        }
        self.trunks.insert(label.to_owned(), trunk);
        Ok(())
    }

    /// Record soft port-clearance keepout voxels around tightly packed ports
    /// so early nets avoid choking off unrouted neighboring ports.
    fn register_port_keepouts(&mut self, jobs: &[(String, Net)]) {
        let timed = self.timed_clock.is_some();
        if !self.escapes.is_empty() && !timed {
            return;
        }
        for (idx, (label, net)) in jobs.iter().enumerate() {
            let net_id = idx as u32;
            let terminals = net
                .source
                .map(|(p, _)| p)
                .into_iter()
                .chain(net.sinks.iter().copied())
                .chain(
                    self.trunks
                        .get(label)
                        .into_iter()
                        .flat_map(|t| [t.start, t.finish]),
                );
            for p in terminals {
                // Escape stubs shift the actual terminal one step out.
                let p = self.escapes.get(&p).copied().unwrap_or(p);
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
                if count <= 2 || timed {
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
                        || self.rear.is_some_and(|x| p.0 > x)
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
        // Reject short sealed pockets at channel entrances before
        // spending the larger detour budget on an unreachable goal.
        let escape_limit = if self.trunks.is_empty() { 2 } else { 4 };
        if !self.goal_can_escape(tree, goal, escape_limit, false, net_id) {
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
            self.branch_bias(net_id)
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
        } else if self.grid == Grid::Compact {
            // Prefer retrying the next placement to a long detour.
            if detailed {
                12_000
            } else {
                4_800
            }
        } else if !self.trunks.is_empty() {
            // Tight approaches often require detours. Give the cheaper
            // search (one state per point and stair count) more room to
            // finish before restarting with separate headings.
            if detailed {
                40_000
            } else {
                16_000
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
            let prev = paths[paths[index].1].0;
            // Candidate edges are not yet in midpoints. Reject stacked
            // ramps, and loops where a changed stair count or heading
            // would let the search reuse one of its own points.
            let ramp = self.grid != Grid::Standard && prev.1 != p.1;
            if ramp || (self.timed_clock.is_some() && prev != p) {
                let m = offset(p, prev);
                let mut at = paths[index].1;
                let mut conflict = false;
                while at != paths[at].1 {
                    let (q, parent) = paths[at];
                    let n = offset(q, paths[parent].0);
                    if p == q
                        || m == n
                        || (ramp && m.0 == n.0 && m.2 == n.2 && m.1.abs_diff(n.1) == 2)
                    {
                        conflict = true;
                        break;
                    }
                    at = parent;
                }
                if conflict {
                    continue;
                }
            }
            seen.insert(key, cost);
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
                    if q.0 < 1 || self.rear.is_some_and(|x| q.0 > x) {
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
                        Some(&owner) if allow_conflict && owner != FIXED && owner != net_id => {
                            conflict = true
                        }
                        _ => continue,
                    }
                    if self.blocked_ramp(p, q) {
                        continue;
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
            || self.blocked_ramp(p, q)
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
            let mut tap = advance((source, 0, init_rem, 0), exit);
            tap.1 = 0;
            tree = vec![tap];
            all_edges.push((source, exit));
        }
        let mut trunk = self.trunks.get(label).copied();
        let mut todo = net.sinks.clone();
        while trunk.is_some() || !todo.is_empty() {
            let sink = if let Some(run) = trunk {
                run.start
            } else {
                let (i, _) = todo
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, g)| {
                        let d_tree = tree
                            .iter()
                            .map(|&(p, n, _, depth)| {
                                10 * distance(p, **g)
                                    + self.branch_bias(net_id) * i32::from(depth)
                                    + STAIR_BRANCH_BIAS * i32::from(n)
                            })
                            .min()
                            .unwrap();
                        (d_tree, distance(source, **g))
                    })
                    .unwrap();
                todo.swap_remove(i)
            };
            let goal = self.escapes.get(&sink).copied().unwrap_or(sink);
            let Some(path) = self.path(net_id, &tree, goal) else {
                return Err((
                    HdlError::Layout(format!("no 3D route for {label} to {goal:?}")),
                    Some((tree, goal, wire_edges)),
                ));
            };
            let mut tap = *tree.iter().find(|&&(p, _, _, _)| p == path[0]).unwrap();
            for pair in path.windows(2) {
                let (p, q) = (pair[0], pair[1]);
                if !self.commit_edge(net_id, p, q, goal) {
                    self.ripup_edges(net_id, &wire_edges);
                    return Err((
                        HdlError::Layout(format!("route doubles back on {label}")),
                        None,
                    ));
                }
                tap = advance(tap, q);
                tree.push(tap);
                all_edges.push((p, q));
                wire_edges.push((p, q));
            }
            if let Some(run) = trunk.take() {
                // Keep the approach and trunk in the emitted tree but remove
                // every upstream tap from the frontier. Even a sink next to
                // the source must be reached via the downstream end.
                for (p, q) in run.edges() {
                    tap = advance(tap, q);
                    all_edges.push((p, q));
                }
                tree.clear();
                tree.push(tap);
            } else if goal != sink {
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
        for label in self.trunks.keys() {
            if !jobs
                .iter()
                .any(|(name, net)| name == label && !net.sinks.is_empty())
            {
                return Err(HdlError::Layout(format!("no consumers for trunk {label}")));
            }
        }
        if self.grid != Grid::Standard {
            for (&p, block) in &build.cells {
                let site = self.grid.lattice(p);
                if self.grid.at(site) == p && is_torch(block) {
                    self.glass_supports.insert(offset(site, (0, 1, 0)));
                }
            }
        }
        self.register_port_keepouts(jobs);
        let (max_reroutes, max_rips) = if self.timed_clock.is_some() {
            // Allow negotiation across many independent congested ports.
            (128, 6)
        } else if self.escapes.is_empty() {
            (10, MAX_NET_RIPS)
        } else {
            (8, MAX_NET_RIPS)
        };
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
                            if o != FIXED && o != net_id {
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
                    if blockers.is_empty() || blockers.iter().any(|&b| rip_count[b] >= max_rips) {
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
            let label = &jobs[idx].0;
            emit_net(
                self.grid,
                build,
                label,
                &rn,
                self.trunks.get(label).copied(),
                &self.weak_sinks,
                &mut delays,
            )?;
        }
        Ok(delays)
    }
}

fn emit_net(
    grid: Grid,
    build: &mut Build,
    label: &str,
    rn: &RoutedNet,
    trunk: Option<Trunk>,
    weak_sinks: &FastSet<Point>,
    delays: &mut HashMap<Point, u32>,
) -> Result<(), HdlError> {
    let shift = |p| trunk.map_or(0, |t| t.shift(p));
    let sink_set: FastSet<Point> = rn.sinks.iter().copied().collect();
    let mut outgoing: FastMap<Point, (u32, Point)> = FastMap::default();
    for &(p, q) in &rn.all_edges {
        outgoing
            .entry(p)
            .and_modify(|e| e.0 += 1)
            .or_insert((1, q));
    }
    let mut need = rn
        .sinks
        .iter()
        .map(|&p| (p, i32::from(!weak_sinks.contains(&p))))
        .collect::<FastMap<_, _>>();
    for &(p, q) in rn.all_edges.iter().rev() {
        let need_q = need.get(&q).copied().unwrap_or(0);
        let n = if p.1 == q.1 {
            // A repeater at i = 1 needs power >= 1 at p (available >= 0) and
            // leaves available = 13 at q. Exiting a packed run adds one elbow
            // dust before i = 1; needing > 13 at q requires i = 2 instead.
            i32::from(shift(p) != 0 && shift(q) == 0) + i32::from(need_q > 13)
        } else {
            3 + need_q
        };
        let a = need.entry(p).or_insert(0);
        *a = n.max(*a);
    }
    let mut available = FastMap::default();
    delays.insert(rn.source, 0);
    available.insert(rn.source, rn.strength as i32 - 1);
    dust(build, grid.at(rn.source), label, None)?;
    for &(p, q) in &rn.all_edges {
        let mut remaining = available[&p];
        let step = (q.0 - p.0, q.1 - p.1, q.2 - p.2);
        let (a, b) = (shift(p), shift(q));
        // The router owns a three-block lattice. Bend one block at
        // each inner elbow, keeping the outer endpoints on the lattice.
        let turn = a != b;
        let lateral = if turn { 0 } else { a };
        let first = if turn && a != 0 { 0 } else { 1 };
        let last = if turn && b != 0 { 4 } else { 3 };
        let steps = last - first + 1;
        let need_q = need.get(&q).copied().unwrap_or(0);
        let refresh = p.1 == q.1 && remaining < steps + need_q;
        // A repeater can sit at i = 3 (the lattice vertex q) when q is a
        // strictly collinear, flat, non-branching pass-through point.
        let can_rep_at_q = p.1 == q.1
            && !turn
            && !sink_set.contains(&q)
            && q != rn.source
            && trunk.is_none_or(|t| q != t.start && q != t.finish)
            && outgoing.get(&q).is_some_and(|&(deg, r)| {
                deg == 1
                    && r.1 == q.1
                    && r.0 - q.0 == step.0
                    && r.2 - q.2 == step.2
                    && shift(q) == shift(r)
            });
        // Place the repeater as late as signal strength allows (i = 3, 2, or 1)
        // to maximize downstream reach up to the full 15-dust / 16-block pitch.
        let rep_pos = if !refresh {
            None
        } else if can_rep_at_q && remaining >= 3 - first {
            Some(3)
        } else if remaining >= 2 - first {
            Some(2)
        } else {
            Some(1)
        };
        for i in first..=last {
            let pos = if i == 4 {
                offset(grid.at(q), (b, 0, 0))
            } else {
                // Keep the flat step at the low end in both directions:
                // a support two blocks above the vertex can cap a rising step.
                let dy = match (grid.rise(), step.1) {
                    (2, 1) => i - 1,
                    (2, -1) => -i.min(2),
                    _ => i * step.1,
                };
                offset(grid.at(p), (lateral + i * step.0, dy, i * step.2))
            };
            let rep = if rep_pos == Some(i) {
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
    // A torch strongly powers the block above it. Glass isolates the
    // new track without changing the gate's own supports.
    let support = if b
        .cells
        .get(&offset(p, (0, -2, 0)))
        .is_some_and(|s| is_torch(s))
    {
        "minecraft:glass"
    } else {
        "minecraft:light_gray_concrete"
    };
    put(b, offset(p, (0, -1, 0)), support)?;
    if let Some(facing) = rep {
        put(b, p, &repeater(facing))
    } else {
        b.labels.insert(p, net.to_owned());
        put(b, p, DUST)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn net(source: Point, sinks: &[Point]) -> Net {
        Net {
            source: Some((source, 15)),
            sinks: sinks.to_vec(),
        }
    }

    #[test]
    fn adjacent_ramps_cannot_mask_a_wire() {
        let mut s = Space::new(Grid::Stacked);
        assert!(s.commit_edge(0, (1, 0, 0), (2, 1, 0), (2, 1, 0)));
        assert!(!s.commit_edge(1, (1, 1, 0), (2, 2, 0), (2, 2, 0)));
        assert!(s.commit_edge(1, (1, 2, 0), (2, 3, 0), (2, 3, 0)));
    }

    #[cfg(feature = "mc-tick")]
    #[test]
    fn stacked_ramps_carry_independent_signals_in_both_directions() {
        // Two parallel ramps with a four-block offset. Drive the two
        // ends independently so a one-way link cannot pass by accident.
        for down in [false, true] {
            let mut b = Build::default();
            let mut space = Space::new(Grid::Compact);
            let mut jobs = Vec::new();
            let mut levers = Vec::new();
            let mut taps = Vec::new();
            for y in [-2, 0] {
                let (lo, hi) = ((1, y, 0), (2, y + 1, 0));
                space.port(lo, (-1, 0, 0));
                space.port(hi, (1, 0, 0));
                let (src, dst, dx) = if down { (hi, lo, 1) } else { (lo, hi, -1) };
                let lever = offset(space.grid.at(src), (dx, 0, 0));
                put(
                    &mut b,
                    lever,
                    "minecraft:lever[face=floor,facing=west,powered=false]",
                )
                .unwrap();
                put(&mut b, offset(lever, (0, -1, 0)), "minecraft:stone").unwrap();
                levers.push(lever);
                taps.push(space.grid.at(dst));
                jobs.push((format!("row{y}"), net(src, &[dst])));
            }
            space.route_all(&mut b, &jobs).unwrap();
            let mut sim = crate::verify::simulate(&b, 100).unwrap();
            let mut mask = 0;
            for bit in [0, 1, 0, 1] {
                let (x, y, z) = levers[bit];
                sim.use_block(x, y, z);
                assert!(sim.settle(100));
                mask ^= 1 << bit;
                for (k, &(x, y, z)) in taps.iter().enumerate() {
                    assert_eq!(
                        sim.power(x, y, z),
                        if mask & (1 << k) != 0 { 12 } else { 0 }
                    );
                }
            }
        }
    }

    #[cfg(feature = "mc-tick")]
    #[test]
    fn a_wire_above_a_torch_is_isolated_and_can_still_climb() {
        let mut b = Build::default();
        let mut s = Space::new(Grid::Stacked);
        put(
            &mut b,
            (6, 0, 0),
            "minecraft:redstone_wall_torch[facing=south,lit=true]",
        )
        .unwrap();
        put(&mut b, (6, 0, -1), "minecraft:stone").unwrap();
        let (lo, hi) = ((1, 0, 0), (2, 1, 0));
        s.port(lo, (-1, 0, 0));
        s.port(hi, (1, 0, 0));
        s.route_all(&mut b, &[("signal".into(), net(lo, &[hi]))])
            .unwrap();
        assert_eq!(b.cells[&(6, 1, 0)], "minecraft:glass");
        assert!(s.blocked_ramp(hi, (3, 0, 0)));
        put(
            &mut b,
            (2, 0, 0),
            "minecraft:lever[face=floor,facing=west,powered=false]",
        )
        .unwrap();
        put(&mut b, (2, -1, 0), "minecraft:stone").unwrap();
        let mut sim = crate::verify::simulate(&b, 100).unwrap();
        assert_eq!(sim.power(6, 2, 0), 0);
        sim.use_block(2, 0, 0);
        assert!(sim.settle(100));
        assert_eq!(sim.power(6, 2, 0), 12);
    }

    #[test]
    fn trunks_reserve_all_or_nothing_in_either_direction() {
        let mut s = Space::default();
        s.port((1, 0, 0), (-1, 0, 0));
        s.escape((1, 0, 0), 1);
        for end in [(2, 0, 0), (2, 1, 0), (2, 0, 1), (5, 0, 0)] {
            assert!(s.trunk("a", (5, 0, 0), end, 0).is_err());
        }
        assert!(s.midpoints.is_empty());
        assert_eq!(s.occupied.len(), 2);
        s.trunk("a", (5, 0, 0), (3, 0, 0), 0).unwrap();
        assert!(s.trunk("a", (4, 1, 3), (4, 1, -3), 0).is_err());
        assert!(s.trunk("b", (4, 0, 3), (4, 0, -3), 0).is_err());
        s.trunk("b", (4, 1, 3), (4, 1, -3), 0).unwrap();
        assert_eq!(s.midpoints.len(), 8);
        assert_eq!(s.occupied.len(), 12);
        assert!(s.route_all(&mut Build::default(), &[]).is_err());
    }

    #[test]
    fn packed_elbows_count_against_signal_strength_and_branch_delay() {
        // Vary the incoming strength to move the repeater across each
        // bend. The two extra dust positions must never be skipped.
        for sign in [-1, 1] {
            for inset in [-1, 1] {
                for strength in 2..=15 {
                    let source = (3, 0, 0);
                    let sink = (3, 0, sign * 24);
                    let mut space = Space::default();
                    space.port(source, (0, 0, -sign));
                    space.port(sink, (0, 0, sign));
                    space
                        .trunk("a", (3, 0, sign * 4), (3, 0, sign * 19), inset)
                        .unwrap();
                    let mut signal = net(source, &[sink]);
                    signal.source = Some((source, strength));
                    let mut b = Build::default();
                    let delays = space.route_all(&mut b, &[("a".into(), signal)]).unwrap();
                    let mut power = strength;
                    let mut repeaters = 0;
                    let mut visit = |x, z| {
                        let cell = &b.cells[&(x, 0, sign * z)];
                        if cell == DUST {
                            power -= 1;
                            assert!(power > 0);
                        } else {
                            assert_eq!(cell, &repeater(if sign == 1 { "north" } else { "south" }));
                            repeaters += 1;
                            power = 16;
                        }
                    };
                    for z in 1..=15 {
                        visit(9, z);
                    }
                    for z in 15..=54 {
                        visit(9 + inset, z);
                    }
                    for z in 54..=72 {
                        visit(9, z);
                    }
                    assert_eq!(delays[&sink], repeaters);
                    assert_eq!(b.cells.len(), (72 + 2 + 1) * 2);
                }
            }
        }
    }

    #[test]
    fn a_nearby_sink_still_uses_the_whole_bus() {
        let mut s = Space::default();
        let (source, near, far) = ((1, 0, 0), (1, 0, 2), (25, 0, 0));
        s.port(source, (-1, 0, 0));
        s.escape(source, 1);
        s.port(near, (-1, 0, 0));
        s.escape(near, 1);
        s.port(far, (1, 0, 0));
        s.escape(far, -1);
        let (start, finish) = ((5, 0, 0), (22, 0, 0));
        s.trunk("bus", start, finish, 0).unwrap();
        let jobs = [("bus".to_string(), net(source, &[near, far]))];
        let mut b = Build::default();
        let d = s.route_all(&mut b, &jobs).unwrap();
        assert!(d[&finish] >= 4 && d[&near] > d[&finish] && d[&far] >= d[&finish]);
        assert_eq!(
            d[&finish],
            (3..=66)
                .filter(|&x| b.cells[&(x, 0, 0)].starts_with("minecraft:repeater"))
                .count() as u32
        );
        assert!((15..=66)
            .all(|x| b.cells[&(x, 0, 0)] == DUST || b.cells[&(x, 0, 0)] == repeater("west")));
    }

    // This port has exactly one legal approach, from (x, 0, 0). For x=4 the
    // first route initially claims it, but congestion repair can release it.
    // For x=10 this would require cutting a fixed trunk, so it must fail.
    fn crossing(x: i32) -> (Space, Build, bool) {
        let mut s = Space::default();
        let (source, far) = ((1, 0, 0), (20, 0, 0));
        s.port(source, (-1, 0, 0));
        s.escape(source, 1);
        s.port(far, (1, 0, 0));
        let (other, goal) = ((x, 0, -4), (x, 0, 1));
        s.port(other, (0, 0, -1));
        for d in [(1, 0, 0), (-1, 0, 0), (0, 0, 1)] {
            s.port(goal, d);
        }
        for y in [-1, 1] {
            s.reserve((x, y, 0), (x, y, 0));
        }
        s.trunk("bus", (7, 0, 0), (17, 0, 0), 0).unwrap();
        let mut b = Build::default();
        let jobs = [
            ("bus".to_owned(), net(source, &[far])),
            ("cross".to_owned(), net(other, &[goal])),
        ];
        let ok = s.route_all(&mut b, &jobs).is_ok();
        (s, b, ok)
    }

    #[test]
    fn negotiated_routing_can_move_the_approach_but_never_the_trunk() {
        let (s, b, ok) = crossing(4);
        assert!(ok);
        assert!(s.history.contains_key(&(4, 0, 0)));
        assert_eq!(s.occupied[&(4, 0, 0)], 1);
        assert_eq!(s.occupied[&(10, 0, 0)], FIXED);
        assert_eq!(b.labels[&(12, 0, 0)], "cross");
        let (_, b, ok) = crossing(10);
        assert!(!ok && b.cells.is_empty());
    }

    #[cfg(feature = "mc-tick")]
    #[test]
    fn parallel_lanes_have_independent_power_and_branch_delays() {
        let mut s = Space::default();
        let mut b = Build::default();
        let mut jobs = Vec::new();
        for z in 0..2 {
            let source = (1, 0, z);
            let wire = format!("lane{z}");
            let near = (1, 0, if z == 0 { -2 } else { 3 });
            let far = (25, 0, z);
            s.port(source, (-1, 0, 0));
            s.port(near, (-1, 0, 0));
            s.port(far, (1, 0, 0));
            jobs.push((wire, net(source, &[near, far])));
            put(
                &mut b,
                (0, 0, 3 * z),
                "minecraft:lever[face=wall,facing=west,powered=false]",
            )
            .unwrap();
            put(&mut b, (1, 0, 3 * z), "minecraft:cyan_concrete").unwrap();
            put(&mut b, (2, -1, 3 * z), "minecraft:cyan_concrete").unwrap();
            put(&mut b, (2, 0, 3 * z), &repeater("west")).unwrap();
        }
        for (z, (wire, _)) in jobs.iter().enumerate() {
            s.trunk(wire, (5, 0, z as i32), (22, 0, z as i32), 0)
                .unwrap();
        }
        let depths = s.route_all(&mut b, &jobs).unwrap();
        let mut sim = crate::verify::simulate(&b, 1000).unwrap();
        let mut state = [false; 2];
        for changed in [0, 1, 0, 1] {
            sim.use_block(0, 0, 3 * changed as i32);
            for tick in 1..=2 + 2 * depths.values().max().unwrap() {
                sim.run_gt(1);
                for (z, (_, job)) in jobs.iter().enumerate() {
                    for tap in job
                        .sinks
                        .iter()
                        .copied()
                        .chain([(5, 0, z as i32), (22, 0, z as i32)])
                    {
                        let (x, y, w) = Grid::Standard.at(tap);
                        let want = state[z] ^ (z == changed && tick >= 2 + 2 * depths[&tap]);
                        assert_eq!(sim.on(x, y, w), want, "tap {tap:?}, tick {tick}");
                    }
                }
            }
            state[changed] = !state[changed];
        }
    }

    #[cfg(feature = "mc-tick")]
    #[test]
    fn long_flat_run_reaches_full_sixteen_block_repeater_pitch() {
        // 60 blocks (20 lattice edges) from (1,0,0) to (21,0,0) uses only 3 repeaters
        // (at x = 18, 34, 50 — exact 16-block pitch = 15 dust + 1 repeater), and
        // still isolates a repeater sitting above a lit redstone torch via glass.
        let mut s = Space::default();
        let mut b = Build::default();
        let source = (1, 0, 0);
        let sink = (21, 0, 0);
        s.port(source, (-1, 0, 0));
        s.port(sink, (1, 0, 0));
        // Put a lit torch 2 blocks underneath the first repeater site (x = 18).
        put(
            &mut b,
            (18, -2, 0),
            "minecraft:redstone_wall_torch[facing=south,lit=true]",
        )
        .unwrap();
        put(&mut b, (18, -2, -1), "minecraft:stone").unwrap();
        put(
            &mut b,
            (0, 0, 0),
            "minecraft:lever[face=wall,facing=west,powered=false]",
        )
        .unwrap();
        put(&mut b, (1, 0, 0), "minecraft:cyan_concrete").unwrap();
        put(&mut b, (2, -1, 0), "minecraft:cyan_concrete").unwrap();
        put(&mut b, (2, 0, 0), &repeater("west")).unwrap();
        let delays = s
            .route_all(&mut b, &[("bus".into(), net(source, &[sink]))])
            .unwrap();
        let reps: Vec<i32> = (3..=63)
            .filter(|&x| b.cells[&(x, 0, 0)].starts_with("minecraft:repeater"))
            .collect();
        assert_eq!(reps, vec![18, 34, 50]);
        assert_eq!(delays[&sink], 3);
        assert_eq!(b.cells[&(18, -1, 0)], "minecraft:glass");
        let mut sim = crate::verify::simulate(&b, 500).unwrap();
        assert_eq!(sim.power(63, 0, 0), 0);
        // Rising and falling edges arrive at exact tick = 2 (input rep) + 2 * 3 = 8 gt.
        for expected in [true, false] {
            sim.use_block(0, 0, 0);
            for tick in 1..=12 {
                sim.run_gt(1);
                let want = if tick >= 8 { expected } else { !expected };
                assert_eq!(sim.on(63, 0, 0), want, "expected={expected}, tick={tick}");
            }
        }
    }
}
