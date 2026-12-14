//! Placement depends only on graph connectivity, pin coordinates and padded
//! cell extents. All three axes are free behind the front panel.
use std::cmp::Reverse;
use std::collections::{BTreeMap, VecDeque};

type Point = (i32, i32, i32);
type V = [i64; 3];
const FRONT: i64 = 2;

#[derive(Clone, Copy)]
struct Cell {
    lo: V,
    size: V,
}

impl Cell {
    // Doubled voxel centres preserve half-block offsets for even extents.
    fn center(self) -> V {
        std::array::from_fn(|a| 2 * self.lo[a] + self.size[a] - 1)
    }

    fn overlaps(self, other: Self, a: usize) -> bool {
        self.lo[a] < other.lo[a] + other.size[a] && other.lo[a] < self.lo[a] + self.size[a]
    }

    fn overlaps_3d(self, other: Self) -> bool {
        self.overlaps(other, 0) && self.overlaps(other, 1) && self.overlaps(other, 2)
    }

    fn at(self, target: V) -> Self {
        let mut lo = std::array::from_fn(|a| (target[a] - self.size[a] + 1).div_euclid(2));
        for (a, v) in lo.iter_mut().enumerate() {
            *v = (*v).clamp(i64::from(i32::MIN), i64::from(i32::MAX) + 1 - self.size[a]);
        }
        lo[0] = lo[0].max(FRONT);
        Self { lo, ..self }
    }
}

fn l1(a: V, b: V) -> i64 {
    (a[0] - b[0]).abs() + (a[1] - b[1]).abs() + (a[2] - b[2]).abs()
}

fn mean_pins(points: &[V], p: usize) -> V {
    if p == 0 {
        return [0; 3];
    }
    let n = p as i64;
    std::array::from_fn(|a| {
        let total = points[..p].iter().map(|pt| pt[a]).sum::<i64>();
        (total + n / 2).div_euclid(n)
    })
}

fn weighted_mean(
    points: &[V],
    neighbors: &[(usize, i64)],
    p: usize,
    placed: Option<&[bool]>,
    fallback: V,
) -> V {
    let mut wsum = 0i64;
    let mut acc = [0i64; 3];
    for &(j, w) in neighbors {
        let m = match placed {
            Some(done) if j < p || done[j - p] => 3,
            _ => 1,
        };
        let eff = w * m;
        wsum += eff;
        for a in 0..3 {
            acc[a] += points[j][a] * eff;
        }
    }
    if wsum <= 0 {
        return fallback;
    }
    std::array::from_fn(|a| (acc[a] + wsum / 2).div_euclid(wsum))
}

// Compute canonical longest-path lengths (fwd + bwd) through each vertex on the
// directed acyclic core via Kahn's topological sort. Cycles are ignored safely.
fn path_lengths(total: usize, edges: &[(usize, usize)]) -> Vec<i64> {
    let mut dir: Vec<(usize, usize)> = edges
        .iter()
        .copied()
        .filter(|&(u, v)| u != v && u < total && v < total)
        .collect();
    dir.sort_unstable();
    dir.dedup();
    let mut out_adj = vec![Vec::<usize>::new(); total];
    let mut indeg = vec![0usize; total];
    for &(u, v) in &dir {
        out_adj[u].push(v);
        indeg[v] += 1;
    }
    let mut queue = VecDeque::new();
    for (v, &d) in indeg.iter().enumerate() {
        if d == 0 {
            queue.push_back(v);
        }
    }
    let mut topo = Vec::with_capacity(total);
    while let Some(u) = queue.pop_front() {
        topo.push(u);
        for &v in &out_adj[u] {
            indeg[v] -= 1;
            if indeg[v] == 0 {
                queue.push_back(v);
            }
        }
    }
    let mut fwd = vec![0i64; total];
    for &u in &topo {
        for &v in &out_adj[u] {
            fwd[v] = fwd[v].max(fwd[u] + 1);
        }
    }
    let mut bwd = vec![0i64; total];
    for &u in topo.iter().rev() {
        for &v in &out_adj[u] {
            bwd[u] = bwd[u].max(bwd[v] + 1);
        }
    }
    (0..total).map(|v| fwd[v] + bwd[v]).collect()
}

// Intersect the line through the desired point with all padded boxes,
// expanded by the moving cell. The union containing its origin gives the
// nearest legal positions in both directions, even when several boxes abut.
fn exits(mut c: Cell, axis: usize, obstacles: &[Cell], sites: &mut Vec<Cell>) {
    let mut intervals = Vec::new();
    for &b in obstacles {
        if c.overlaps(b, (axis + 1) % 3) && c.overlaps(b, (axis + 2) % 3) {
            intervals.push((b.lo[axis] - c.size[axis] + 1, b.lo[axis] + b.size[axis]));
        }
    }
    intervals.sort_unstable();
    let pos = c.lo[axis];
    let mut runs = intervals.into_iter().peekable();
    while let Some((start, mut end)) = runs.next() {
        if start > pos {
            break;
        }
        while let Some((_, next)) = runs.next_if(|&(lo, _)| lo <= end) {
            end = end.max(next);
        }
        if pos < end {
            c.lo[axis] = end;
            if end + c.size[axis] - 1 <= i64::from(i32::MAX) {
                sites.push(c);
            }
            c.lo[axis] = start - 1;
            if c.lo[0] >= FRONT && c.lo[axis] >= i64::from(i32::MIN) {
                sites.push(c);
            }
            return;
        }
    }
    sites.push(c);
}

fn cost(
    c: Cell,
    points: &[V],
    neighbors: &[(usize, i64)],
    seed: V,
    origin: V,
    obstacles: &[Cell],
    panel: Option<&Panel>,
) -> (i64, i64, V) {
    let center = c.center();
    let wire: i64 = neighbors
        .iter()
        .map(|&(j, w)| w * l1(points[j], center))
        .sum();
    // Prefer short runs. Penalize placing cells behind other boxes in the
    // same panel footprint, where all their pins would need a detour.
    // A light translation-invariant origin term prevents lateral sprawl.
    let shadows = obstacles
        .iter()
        .filter(|&&b| b.lo[0] < c.lo[0] && c.overlaps(b, 1) && c.overlaps(b, 2))
        .count() as i64;
    let depth = c.lo[0] - FRONT;
    (
        8 * wire
            + 8 * depth
            + 32 * shadows
            + 4 * l1(seed, center)
            + l1(origin, center)
            + panel.map_or(0, |bounds| bounds.penalty(center)),
        depth,
        c.lo,
    )
}

// Project both the pins and the constrained word slots onto the YZ
// plane. Keep scalar logic near that footprint without forbidding an
// escape when every interior position is occupied.
struct Panel {
    min: V,
    max: V,
}

impl Panel {
    fn penalty(&self, center: V) -> i64 {
        // One step outside costs as much as lengthening eight local
        // gate connections by a step (wire weight 8, cell weight 2).
        (1..=2)
            .map(|a| (center[a] - center[a].clamp(self.min[a], self.max[a])).abs())
            .sum::<i64>()
            * 128
    }
}

pub(super) fn between_panels(
    pins: &[Point],
    sizes: &[Point],
    edges: &[(usize, usize)],
) -> Vec<Point> {
    let mut bounds = Panel {
        min: [i64::MAX; 3],
        max: [i64::MIN; 3],
    };
    for &(x, y, z) in pins {
        for (a, coord) in [x, y, z].into_iter().enumerate() {
            let p = 2 * i64::from(coord);
            bounds.min[a] = bounds.min[a].min(p);
            bounds.max[a] = bounds.max[a].max(p);
        }
    }
    solve(
        pins,
        sizes,
        edges,
        (!pins.is_empty()).then_some(&bounds),
        None,
    )
}

/// Return minimum corners of padded cells, in caller order. Pins are fixed
/// vertices 0..pins.len(), with cells immediately following them.
pub(super) fn place(pins: &[Point], sizes: &[Point], edges: &[(usize, usize)]) -> Vec<Point> {
    solve(pins, sizes, edges, None, None)
}

/// Edges arrive in topological order, followed by the register D and
/// panel sinks. Split each register at Q/D for path depth, while keeping
/// both ends on the same physical cell for placement.
fn timing_weights(p: usize, n: usize, regs: usize, edges: &[(usize, usize)]) -> Vec<usize> {
    let logic = p + regs;
    let mut forward = vec![0usize; p + n];
    let mut backward = vec![0usize; p + n];
    let mut fanout = vec![0usize; p + n];
    for &(u, v) in edges {
        fanout[u] += 1;
        if v >= logic {
            forward[v] = forward[v].max(forward[u] + 1);
        }
    }
    for &(u, v) in edges.iter().rev() {
        if u >= logic {
            backward[u] = backward[u].max(backward[v] + 1);
        }
    }
    let longest = 1 + *forward.iter().max().unwrap();
    // Compress the relative path length to a cubic percentage to favor
    // long paths. Discount high fanout so one shared enable cannot drag
    // every consumer out of its local cluster. Use integers for stable ties.
    edges
        .iter()
        .map(|&(u, v)| {
            let depth = (forward[u] + 1 + backward[v]) as u128;
            let pct = (100 * depth.pow(3) / (longest as u128).pow(3)) as usize;
            1 + 8 * pct / (100 * (1 + fanout[u].ilog2() as usize))
        })
        .collect()
}

pub(super) fn timed(
    pins: &[Point],
    sizes: &[Point],
    edges: &[(usize, usize)],
    regs: usize,
) -> Vec<Point> {
    // The clock is balanced after routing. Its star is not a data
    // dependency and otherwise attracts every register to the front.
    let data: Vec<_> = edges
        .iter()
        .copied()
        .filter(|&(u, _)| u != pins.len() - 1)
        .collect();
    let weights = timing_weights(pins.len(), sizes.len(), regs, &data);
    solve(pins, sizes, &data, None, Some(&weights))
}

fn solve(
    pins: &[Point],
    sizes: &[Point],
    edges: &[(usize, usize)],
    panel: Option<&Panel>,
    weights: Option<&[usize]>,
) -> Vec<Point> {
    let p = pins.len();
    let n = sizes.len();
    if n == 0 {
        return Vec::new();
    }

    // Build canonical sorted adjacency with port-proximity weighting (3:2 pin:cell).
    let mut adj_maps: Vec<BTreeMap<usize, i64>> = vec![BTreeMap::new(); n];
    let mut pin_deg = vec![0usize; n];
    let mut total_deg = vec![0usize; n];
    for (idx, &(u, v)) in edges.iter().enumerate() {
        let weight = weights.map_or(1, |w| w[idx]);
        if u == v {
            continue;
        }
        for (i, j) in [(u, v), (v, u)] {
            if i >= p {
                let ci = i - p;
                total_deg[ci] += weight;
                if j < p {
                    pin_deg[ci] += weight;
                }
                let w = if j < p { 3 } else { 2 };
                *adj_maps[ci].entry(j).or_insert(0) += w * weight as i64;
            }
        }
    }
    let neighbors: Vec<Vec<(usize, i64)>> = adj_maps
        .into_iter()
        .map(|m| m.into_iter().collect())
        .collect();
    let crit = path_lengths(p + n, edges);

    let mut points: Vec<V> = pins
        .iter()
        .map(|&(x, y, z)| [x, y, z].map(|v| i64::from(v) * 2))
        .collect();
    let origin = mean_pins(&points, p);
    let mut cells: Vec<_> = sizes
        .iter()
        .map(|&(x, y, z)| {
            let size = [x, y, z].map(i64::from);
            assert!(size.iter().all(|&s| s > 0));
            Cell { lo: [0; 3], size }.at(origin)
        })
        .collect();
    points.extend(cells.iter().map(|c| c.center()));

    // Solve a port-weighted spring embedding with fixed pins before exclusion.
    // Bounded sweeps also handle disconnected components and cycles.
    for _ in 0..24 {
        for (i, ns) in neighbors.iter().enumerate() {
            let mut target = weighted_mean(&points, ns, p, None, origin);
            target[0] = target[0].max(2 * FRONT + cells[i].size[0] - 1);
            points[p + i] = target;
        }
    }
    let seeds = points[p..].to_vec();

    // Dynamic max-connectivity frontier order: repeatedly commit the unplaced
    // cell most strongly connected to fixed pins and already-committed cells,
    // breaking ties by port degree and DAG critical-path length.
    let mut in_order = vec![false; n];
    let mut frontier = vec![0i64; n];
    for (i, ns) in neighbors.iter().enumerate() {
        for &(v, w) in ns {
            if v < p {
                frontier[i] += w;
            }
        }
    }
    let mut order = Vec::with_capacity(n);
    for _ in 0..n {
        let next = (0..n)
            .filter(|&i| !in_order[i])
            .max_by_key(|&i| {
                (
                    frontier[i],
                    pin_deg[i],
                    crit[p + i],
                    total_deg[i],
                    Reverse(i),
                )
            })
            .unwrap();
        in_order[next] = true;
        order.push(next);
        for &(v, w) in &neighbors[next] {
            if v >= p && !in_order[v - p] {
                frontier[v - p] += w;
            }
        }
    }

    let fixed: Vec<_> = points[..p]
        .iter()
        .filter(|c| c[0] >= 2 * FRONT)
        .map(|c| Cell {
            lo: c.map(|v| v / 2),
            size: [1; 3],
        })
        .collect();
    let mut placed = vec![false; n];
    let mut obstacles = Vec::with_capacity(fixed.len() + n);
    let mut sites = Vec::with_capacity(64);
    let mut anchors = Vec::with_capacity(8);

    // Commit frontier-connected cells first. In pass 0 weight committed
    // neighbors and pins above provisional seeds, and probe exits around the
    // heaviest placed neighbors as well as the barycentre and seed.
    // The timing-driven order already clusters the longest data paths.
    // Limit refinement of the large graph to one reverse and forward sweep.
    let passes = if weights.is_some() { 3 } else { 5 };
    for pass in 0..passes {
        let mut changed = false;
        let mut previous = None;
        for &i in &order {
            obstacles.clear();
            obstacles.extend_from_slice(&fixed);
            obstacles.extend(
                cells
                    .iter()
                    .enumerate()
                    .filter_map(|(j, &b)| (j != i && placed[j]).then_some(b)),
            );
            sites.clear();
            if placed[i] {
                sites.push(cells[i]);
            }
            let target = weighted_mean(
                &points,
                &neighbors[i],
                p,
                (pass == 0).then_some(placed.as_slice()),
                seeds[i],
            );
            let desired = cells[i].at(target);
            let seed = cells[i].at(seeds[i]);
            anchors.clear();
            anchors.push(desired);
            if seed.lo != desired.lo {
                anchors.push(seed);
            }
            if let Some(prev) = previous {
                let c = cells[i].at(prev);
                if !anchors.iter().any(|a| a.lo == c.lo) {
                    anchors.push(c);
                }
            }
            let mut placed_ns: Vec<(i64, usize)> = neighbors[i]
                .iter()
                .filter(|&&(v, _)| v >= p && placed[v - p])
                .map(|&(v, w)| (w, v - p))
                .collect();
            placed_ns.sort_unstable_by_key(|&(w, j)| (Reverse(w), l1(points[p + j], target), j));
            for &(_, j) in placed_ns.iter().take(3) {
                let c = cells[i].at(points[p + j]);
                if !anchors.iter().any(|a| a.lo == c.lo) {
                    anchors.push(c);
                }
            }
            for &candidate in &anchors {
                if !obstacles.iter().any(|&b| candidate.overlaps_3d(b)) {
                    sites.push(candidate);
                    if candidate.lo == desired.lo && desired.lo == seed.lo {
                        break;
                    }
                    continue;
                }
                for a in 0..3 {
                    exits(candidate, a, &obstacles, &mut sites);
                }
            }
            let best = sites
                .iter()
                .copied()
                .min_by_key(|&c| {
                    cost(
                        c,
                        &points,
                        &neighbors[i],
                        seeds[i],
                        origin,
                        &obstacles,
                        panel,
                    )
                })
                .expect("open positive X direction");
            changed |= cells[i].lo != best.lo;
            cells[i] = best;
            placed[i] = true;
            points[p + i] = best.center();
            previous = Some(best.center());
        }
        if pass > 0 && !changed {
            break;
        }
        order.reverse();
    }

    // Deterministic local pairwise swap refinement between connected cells.
    for _ in 0..2 {
        let mut swapped = false;
        for i in 0..n {
            for &(v, _) in &neighbors[i] {
                if v < p {
                    continue;
                }
                let j = v - p;
                if j <= i {
                    continue;
                }
                let ci = Cell {
                    lo: cells[j].lo,
                    size: cells[i].size,
                };
                let cj = Cell {
                    lo: cells[i].lo,
                    size: cells[j].size,
                };
                if ci.overlaps_3d(cj)
                    || fixed
                        .iter()
                        .any(|&b| ci.overlaps_3d(b) || cj.overlaps_3d(b))
                    || (0..n).any(|k| {
                        k != i && k != j && (ci.overlaps_3d(cells[k]) || cj.overlaps_3d(cells[k]))
                    })
                {
                    continue;
                }
                let old_wire: i64 = neighbors[i]
                    .iter()
                    .map(|&(k, w)| w * l1(points[k], points[p + i]))
                    .sum::<i64>()
                    + neighbors[j]
                        .iter()
                        .map(|&(k, w)| w * l1(points[k], points[p + j]))
                        .sum::<i64>();
                let pi = ci.center();
                let pj = cj.center();
                let new_wire: i64 = neighbors[i]
                    .iter()
                    .map(|&(k, w)| w * l1(if k == p + j { pj } else { points[k] }, pi))
                    .sum::<i64>()
                    + neighbors[j]
                        .iter()
                        .map(|&(k, w)| w * l1(if k == p + i { pi } else { points[k] }, pj))
                        .sum::<i64>();
                if new_wire < old_wire {
                    cells[i] = ci;
                    cells[j] = cj;
                    points[p + i] = pi;
                    points[p + j] = pj;
                    swapped = true;
                }
            }
        }
        if !swapped {
            break;
        }
    }

    cells
        .into_iter()
        .map(|c| (c.lo[0] as i32, c.lo[1] as i32, c.lo[2] as i32))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn legal(positions: &[Point], sizes: &[Point]) {
        assert_eq!(positions.len(), sizes.len());
        for (i, &(x, y, z)) in positions.iter().enumerate() {
            assert!(i64::from(x) >= FRONT);
            let (w, h, d) = sizes[i];
            for j in 0..i {
                let (u, v, r) = positions[j];
                let (a, b, c) = sizes[j];
                assert!(
                    x + w <= u
                        || u + a <= x
                        || y + h <= v
                        || v + b <= y
                        || z + d <= r
                        || r + c <= z,
                    "cells {i} and {j} overlap"
                );
            }
        }
    }

    #[test]
    fn criticality_cuts_feedback_and_discounts_shared_drivers() {
        // Pins 0..2, Q/D 2 and 3, three gates and a one-gate shortcut.
        let edges = [(2, 4), (4, 5), (5, 6), (2, 7), (6, 2), (7, 3)];
        let weights = timing_weights(2, 6, 2, &edges);
        assert_eq!(weights, [5, 9, 9, 1, 9, 1]);
    }

    #[test]
    fn overlapping_intervals_merge_in_both_directions() {
        let boxes = [0, 2, 5].map(|z| Cell {
            lo: [5, 0, z],
            size: [2, 3, 2],
        });
        let mut sites = vec![];
        exits(
            Cell {
                lo: [5, 0, 3],
                size: [1, 1, 3],
            },
            2,
            &boxes,
            &mut sites,
        );
        assert_eq!(sites.iter().map(|b| b.lo[2]).collect::<Vec<_>>(), [7, -3]);
    }

    #[test]
    fn arbitrary_pin_coordinates_drive_placement() {
        let pins = [(0, 32, -21), (1, -17, 24), (0, 4, -50)];
        let sizes = [(7, 5, 3); 3];
        let edges = [(0, 4), (1, 5), (3, 2)];
        let got = place(&pins, &sizes, &edges);
        assert_eq!(got, [(2, 2, -51), (2, 30, -22), (2, -19, 23)]);
        let shifted = pins.map(|(x, y, z)| (x, y - 9, z + 23));
        assert_eq!(
            place(&shifted, &sizes, &edges),
            got.iter()
                .map(|&(x, y, z)| (x, y - 9, z + 23))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn cells_follow_a_chain_between_fixed_pins() {
        let pins = [(0, -30, 20), (0, 30, -20)];
        let sizes = [(4, 5, 4); 3];
        let edges = [(0, 2), (2, 3), (3, 4), (4, 1)];
        let pos = place(&pins, &sizes, &edges);
        legal(&pos, &sizes);
        assert!(pos.windows(2).all(|w| w[0].1 < w[1].1 && w[0].2 > w[1].2));
    }

    #[test]
    fn crowded_mixed_boxes_are_legal_and_repeatable() {
        let pins = [(0, 1, -1), (0, 5, 4), (6, 0, 0)];
        let sizes: Vec<_> = (0..64).map(|i| (2 + i % 5, 3 + i % 4, 2 + i % 7)).collect();
        let mut edges: Vec<_> = (0..64)
            .flat_map(|i| [(i % 3, 3 + i), (2 + i, 3 + i)])
            .collect();
        let pos = place(&pins, &sizes, &edges);
        legal(&pos, &sizes);
        assert!(pos.iter().any(|x| i64::from(x.0) > FRONT));
        for (&(x, y, z), &(w, h, d)) in pos.iter().zip(&sizes) {
            assert!(x > 6 || x + w <= 6 || y > 0 || y + h <= 0 || z > 0 || z + d <= 0);
        }
        edges.reverse();
        assert_eq!(place(&pins, &sizes, &edges), pos);
    }

    #[test]
    fn coincident_targets_use_all_three_dimensions() {
        let sizes = [(4, 4, 4); 64];
        let pos = place(&[], &sizes, &[]);
        legal(&pos, &sizes);
        assert!(pos
            .iter()
            .any(|&(x, y, z)| i64::from(x) > FRONT && y != -2 && z != -2));
        let (min_y, max_y) = pos
            .iter()
            .map(|p| p.1)
            .fold((0, 0), |(a, b), v| (a.min(v), b.max(v)));
        assert!(
            max_y - min_y < 64,
            "coincident anchors must not form a long line"
        );
    }

    #[test]
    fn disconnected_components_need_no_panel() {
        assert!(place(&[], &[], &[]).is_empty());
        let sizes = [(3, 3, 3); 10];
        legal(&place(&[], &sizes, &[(0, 1), (1, 2), (2, 0)]), &sizes);
    }
}
