//! Placement depends only on graph connectivity, pin coordinates and padded
//! cell extents. All three axes are free behind the front panel.
use std::cmp::Reverse;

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

    fn at(self, target: V) -> Self {
        let mut lo = std::array::from_fn(|a| (target[a] - self.size[a] + 1).div_euclid(2));
        for (a, v) in lo.iter_mut().enumerate() {
            *v = (*v).clamp(i64::from(i32::MIN), i64::from(i32::MAX) + 1 - self.size[a]);
        }
        lo[0] = lo[0].max(FRONT);
        Self { lo, ..self }
    }
}

fn mean(points: &[V], neighbors: &[usize], fallback: V) -> V {
    if neighbors.is_empty() {
        return fallback;
    }
    let n = neighbors.len() as i64;
    std::array::from_fn(|a| {
        let total = neighbors.iter().map(|&j| points[j][a]).sum::<i64>();
        (total + n / 2).div_euclid(n)
    })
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

fn cost(c: Cell, points: &[V], neighbors: &[usize], seed: V, obstacles: &[Cell]) -> (i64, i64, V) {
    let center = c.center();
    let length = |p: V| (0..3).map(|a| (p[a] - center[a]).abs()).sum::<i64>();
    let wire = neighbors.iter().map(|&j| length(points[j])).sum::<i64>();
    // Prefer short runs. Penalize placing cells behind other boxes in the
    // same panel footprint, where all their pins would need a detour.
    let shadows = obstacles
        .iter()
        .filter(|&&b| b.lo[0] < c.lo[0] && c.overlaps(b, 1) && c.overlaps(b, 2))
        .count() as i64;
    let depth = c.lo[0] - FRONT;
    (
        4 * wire + 2 * depth + 8 * shadows + length(seed),
        depth,
        c.lo,
    )
}

/// Return minimum corners of padded cells, in caller order. Pins are fixed
/// vertices 0..pins.len(), with cells immediately following them.
pub(super) fn place(pins: &[Point], sizes: &[Point], edges: &[(usize, usize)]) -> Vec<Point> {
    let p = pins.len();
    let mut neighbors = vec![Vec::new(); sizes.len()];
    for &(u, v) in edges {
        for (i, j) in [(u, v), (v, u)] {
            if i >= p && i != j {
                neighbors[i - p].push(j);
            }
        }
    }
    let mut points: Vec<V> = pins
        .iter()
        .map(|&(x, y, z)| [x, y, z].map(|v| i64::from(v) * 2))
        .collect();
    let origin = mean(&points, &(0..p).collect::<Vec<_>>(), [0; 3]);
    let mut cells: Vec<_> = sizes
        .iter()
        .map(|&(x, y, z)| {
            let size = [x, y, z].map(i64::from);
            assert!(size.iter().all(|&s| s > 0));
            Cell { lo: [0; 3], size }.at(origin)
        })
        .collect();
    points.extend(cells.iter().map(|c| c.center()));
    // Solve a spring embedding with fixed pins before introducing exclusion.
    // Bounded sweeps also handle disconnected components and cycles.
    for _ in 0..24 {
        for (i, ns) in neighbors.iter().enumerate() {
            let mut target = mean(&points, ns, origin);
            target[0] = target[0].max(2 * FRONT + cells[i].size[0] - 1);
            points[p + i] = target;
        }
    }
    let seeds = points[p..].to_vec();
    let mut order: Vec<_> = (0..sizes.len()).collect();
    order.sort_unstable_by_key(|&i| {
        let ns = &neighbors[i];
        (
            Reverse(ns.iter().filter(|&&v| v < p).count()),
            Reverse(ns.len()),
            i,
        )
    });
    let fixed: Vec<_> = points[..p]
        .iter()
        .filter(|c| c[0] >= 2 * FRONT)
        .map(|c| Cell {
            lo: c.map(|v| v / 2),
            size: [1; 3],
        })
        .collect();
    let mut placed = vec![false; sizes.len()];
    let mut obstacles = Vec::with_capacity(fixed.len() + cells.len());
    let mut sites = Vec::with_capacity(19);
    // Commit the most constrained cells first. Revisit in both directions
    // once neighbors have actual positions instead of provisional centres.
    for pass in 0..5 {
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
            let target = mean(&points, &neighbors[i], seeds[i]);
            // Crowded cells can share a barycentre. Also explore the
            // previous placement's faces to fill corners that cannot be
            // reached on a single axis from that common point.
            let desired = cells[i].at(target);
            let seed = cells[i].at(seeds[i]);
            let anchors = [
                Some(desired),
                (seed.lo != desired.lo).then_some(seed),
                previous.map(|center| cells[i].at(center)),
            ];
            for candidate in anchors.into_iter().flatten() {
                if !obstacles
                    .iter()
                    .any(|&b| (0..3).all(|a| candidate.overlaps(b, a)))
                {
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
                .min_by_key(|&c| cost(c, &points, &neighbors[i], seeds[i], &obstacles))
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
