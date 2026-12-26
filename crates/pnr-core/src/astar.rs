//! Weighted grid A* over a [`Fabric`], with route-to-net targets and
//! external per-cell costs (the hook negotiated congestion uses).

use crate::fabric::{Fabric, RouteCtx, State};
use crate::grid::Pos;
use std::cmp::Reverse;
use std::collections::{BTreeSet, BinaryHeap, HashMap};
use std::hash::{BuildHasherDefault, Hasher};

/// Fast deterministic non-cryptographic hasher (FxHash) for internal lookup
/// tables (never iterated for output ordering, preserving determinism).
#[derive(Default)]
pub(crate) struct FxHasher {
    hash: u64,
}

impl Hasher for FxHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.hash
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        const K: u64 = 0x517c_c1b7_2722_0a95;
        let mut h = self.hash;
        let mut chunks = bytes.chunks_exact(8);
        for chunk in &mut chunks {
            let v = u64::from_ne_bytes(chunk.try_into().unwrap());
            h = (h.rotate_left(5) ^ v).wrapping_mul(K);
        }
        let rem = chunks.remainder();
        if !rem.is_empty() {
            let mut v = 0u64;
            for &b in rem {
                v = (v << 8) | b as u64;
            }
            h = (h.rotate_left(5) ^ v).wrapping_mul(K);
        }
        self.hash = h;
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        const K: u64 = 0x517c_c1b7_2722_0a95;
        self.hash = (self.hash.rotate_left(5) ^ i as u64).wrapping_mul(K);
    }

    #[inline]
    fn write_i32(&mut self, i: i32) {
        self.write_u32(i as u32);
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        const K: u64 = 0x517c_c1b7_2722_0a95;
        self.hash = (self.hash.rotate_left(5) ^ i).wrapping_mul(K);
    }

    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.write_u64(i as u64);
    }
}

pub(crate) type FastHashMap<K, V> = HashMap<K, V, BuildHasherDefault<FxHasher>>;

/// A routing request: source cell, target cell set, weighting and budget.
#[derive(Clone, Debug)]
pub struct RouteRequest {
    /// Source cell.
    pub src: Pos,
    /// Target cells. Reaching ANY of them completes the route
    /// (multi-terminal / route-to-net joining).
    ///
    /// Route-to-net trap (paid for in the Python prototype): when joining a
    /// source to its OWN net, the caller must exclude the source's side of
    /// the net from this set, or the route "succeeds" instantly without
    /// laying a single cell. See [`RouteRequest::to_net_excluding`].
    pub dsts: BTreeSet<Pos>,
    /// Heuristic weight as a rational `num/den` (weighted A*; the prototype
    /// used 1.3 = 13/10: slightly suboptimal paths, much less exploration).
    pub eps_num: u32,
    /// Denominator of the heuristic weight.
    pub eps_den: u32,
    /// Iteration cap; the search reports failure when exhausted.
    pub max_iter: usize,
}

impl RouteRequest {
    /// A request with the prototype's defaults (eps = 1.3, 1.2M iterations).
    pub fn new(src: Pos, dst: Pos) -> Self {
        let mut dsts = BTreeSet::new();
        dsts.insert(dst);
        RouteRequest {
            src,
            dsts,
            eps_num: 13,
            eps_den: 10,
            max_iter: 1_200_000,
        }
    }

    /// Route-to-net: target every cell of `net_cells` that survives
    /// `keep`. Pass a predicate that excludes the source's own side of the
    /// net — the regression that mandated this: a source port already
    /// labelled with the target net "routed" in zero cells.
    pub fn to_net_excluding(
        src: Pos,
        net_cells: impl IntoIterator<Item = Pos>,
        keep: impl Fn(Pos) -> bool,
    ) -> Self {
        let dsts: BTreeSet<Pos> = net_cells.into_iter().filter(|p| keep(*p)).collect();
        RouteRequest {
            src,
            dsts,
            eps_num: 13,
            eps_den: 10,
            max_iter: 1_200_000,
        }
    }
}

/// One step of a found path: the cell plus the move tag that entered it.
/// The first step is the source and carries no tag.
#[derive(Clone, Debug)]
pub struct PathStep<T> {
    /// Cell position.
    pub pos: Pos,
    /// Move that entered this cell (`None` for the source).
    pub tag: Option<T>,
}

/// Weighted A* over the fabric. `extra_cost` is charged per footprint cell
/// of every candidate (history + present-sharing costs during negotiation;
/// pass `|_| 0` when routing alone). Returns `None` when no legal path
/// exists within the iteration budget.
pub fn route<F: Fabric>(
    fabric: &F,
    req: &RouteRequest,
    ctx: &RouteCtx,
    extra_cost: &dyn Fn(Pos) -> u32,
) -> Option<Vec<PathStep<F::Tag>>> {
    route_with_dust_cost(fabric, req, ctx, extra_cost, &|_| 0)
}

/// [`route`], also returning every cell the path occupies: the source, then
/// each move's footprint. Path steps alone omit the inside of a via.
#[allow(clippy::type_complexity)]
pub(crate) fn route_with_footprint<F: Fabric>(
    fabric: &F,
    req: &RouteRequest,
    ctx: &RouteCtx,
    extra_cost: &dyn Fn(Pos) -> u32,
) -> Option<(Vec<PathStep<F::Tag>>, Vec<Pos>)> {
    if req.dsts.is_empty() {
        return None;
    }
    let single_dst = (req.dsts.len() == 1).then(|| *req.dsts.iter().next().unwrap());
    let dst_vec: Vec<Pos> = if single_dst.is_none() {
        req.dsts.iter().copied().collect()
    } else {
        Vec::new()
    };
    let h = |p: Pos| -> u64 {
        if let Some(d) = single_dst {
            p.manhattan(d) as u64
        } else {
            let mut best = u32::MAX;
            for &q in &dst_vec {
                let d = p.manhattan(q);
                if d < best {
                    best = d;
                }
            }
            best as u64
        }
    };
    let is_goal = |p: Pos| -> bool {
        if let Some(d) = single_dst {
            p == d
        } else {
            req.dsts.contains(&p)
        }
    };
    let eps_den = req.eps_den as u64;
    let eps_num = req.eps_num as u64;
    let f = |g: u64, hp: u64| -> u64 { eps_den.saturating_mul(g).saturating_add(eps_num.saturating_mul(hp)) };

    let start = State {
        pos: req.src,
        mem: fabric.start_memory(),
    };
    if is_goal(req.src) {
        let path = vec![PathStep {
            pos: req.src,
            tag: None,
        }];
        return Some((path, vec![req.src]));
    }

    let mut seq: u64 = 0;
    let mut open: BinaryHeap<Reverse<(u64, u64, usize)>> = BinaryHeap::with_capacity(256);
    let mut states: Vec<State<F::Memory>> = vec![start.clone()];
    let mut tags: Vec<Option<F::Tag>> = vec![None];
    let mut parent: Vec<Option<(usize, usize)>> = vec![None];
    let mut gbest: FastHashMap<State<F::Memory>, (u64, usize)> = FastHashMap::default();
    gbest.insert(start, (0, 0));
    open.push(Reverse((f(0, h(req.src)), seq, 0)));

    let mut it = 0usize;
    while let Some(Reverse((_, _, id))) = open.pop() {
        it += 1;
        if it > req.max_iter {
            break;
        }
        let s = states[id].clone();
        let (g, best_id) = *gbest.get(&s).expect("popped state was inserted");
        if best_id != id {
            continue;
        }
        if is_goal(s.pos) {
            let mut path = Vec::new();
            let mut cells = vec![req.src];
            let mut cur = id;
            loop {
                path.push(PathStep {
                    pos: states[cur].pos,
                    tag: tags[cur].clone(),
                });
                let Some((from, k)) = parent[cur] else {
                    break;
                };
                cells.extend(fabric.moves(&states[from], ctx).swap_remove(k).footprint);
                cur = from;
            }
            path.reverse();
            return Some((path, cells));
        }
        for (k, cand) in fabric.moves(&s, ctx).into_iter().enumerate() {
            if !fabric.legal(&s, &cand, ctx) {
                continue;
            }
            let step: u64 = fabric.cost(&cand, ctx) as u64
                + cand
                    .footprint
                    .iter()
                    .map(|p| extra_cost(*p) as u64)
                    .sum::<u64>();
            let ng = g.saturating_add(step);
            let better = match gbest.get(&cand.to) {
                Some((old, _)) => ng < *old,
                None => true,
            };
            if better {
                seq += 1;
                let nid = states.len();
                let to_pos = cand.to.pos;
                states.push(cand.to.clone());
                tags.push(Some(cand.tag));
                parent.push(Some((id, k)));
                gbest.insert(cand.to, (ng, nid));
                open.push(Reverse((f(ng, h(to_pos)), seq, nid)));
            }
        }
    }
    None
}

/// Weighted A* with separate footprint (`extra_cost`) and dust-clearance
/// (`dust_extra_cost`) penalty callbacks.
pub fn route_with_dust_cost<F: Fabric>(
    fabric: &F,
    req: &RouteRequest,
    ctx: &RouteCtx,
    extra_cost: &dyn Fn(Pos) -> u32,
    dust_extra_cost: &dyn Fn(Pos) -> u32,
) -> Option<Vec<PathStep<F::Tag>>> {
    if req.dsts.is_empty() {
        return None;
    }
    let single_dst = (req.dsts.len() == 1).then(|| *req.dsts.iter().next().unwrap());
    let dst_vec: Vec<Pos> = if single_dst.is_none() {
        req.dsts.iter().copied().collect()
    } else {
        Vec::new()
    };
    let h = |p: Pos| -> u64 {
        if let Some(d) = single_dst {
            p.manhattan(d) as u64
        } else {
            let mut best = u32::MAX;
            for &q in &dst_vec {
                let d = p.manhattan(q);
                if d < best {
                    best = d;
                }
            }
            best as u64
        }
    };
    let is_goal = |p: Pos| -> bool {
        if let Some(d) = single_dst {
            p == d
        } else {
            req.dsts.contains(&p)
        }
    };
    // Integer weighted A*: order by eps_den*g + eps_num*h, which is
    // order-equivalent to g + (eps_num/eps_den)*h. A monotone sequence
    // number breaks ties deterministically (FIFO among equals).
    let eps_den = req.eps_den as u64;
    let eps_num = req.eps_num as u64;
    let f = |g: u64, hp: u64| -> u64 { eps_den.saturating_mul(g).saturating_add(eps_num.saturating_mul(hp)) };

    let start = State {
        pos: req.src,
        mem: fabric.start_memory(),
    };
    // Trivial completion: the source is already on the target net. Callers
    // joining a net must exclude the source side (see RouteRequest docs).
    if is_goal(req.src) {
        return Some(vec![PathStep {
            pos: req.src,
            tag: None,
        }]);
    }

    let mut seq: u64 = 0;
    let mut open: BinaryHeap<Reverse<(u64, u64, usize)>> = BinaryHeap::with_capacity(256);
    // Heap entries carry an id into `states`; states/came/gbest are parallel.
    let mut states: Vec<State<F::Memory>> = Vec::with_capacity(256);
    let mut tags: Vec<Option<F::Tag>> = Vec::with_capacity(256);
    let mut parent: Vec<Option<usize>> = Vec::with_capacity(256);
    states.push(start.clone());
    tags.push(None);
    parent.push(None);

    let mut gbest: FastHashMap<State<F::Memory>, (u64, usize)> = FastHashMap::default();
    gbest.insert(start, (0, 0));
    open.push(Reverse((f(0, h(req.src)), seq, 0)));

    let mut it = 0usize;
    let ctx_val = *ctx;
    while let Some(Reverse((_, _, id))) = open.pop() {
        it += 1;
        if it > req.max_iter {
            break;
        }
        let s = states[id].clone();
        let (g, best_id) = *gbest.get(&s).expect("popped state was inserted");
        if best_id != id {
            continue; // stale heap entry
        }
        if is_goal(s.pos) {
            // Reconstruct.
            let mut path = Vec::new();
            let mut cur = id;
            loop {
                path.push(PathStep {
                    pos: states[cur].pos,
                    tag: tags[cur].clone(),
                });
                match parent[cur] {
                    Some(from) => cur = from,
                    None => break,
                }
            }
            path.reverse();
            return Some(path);
        }
        fabric.visit_legal_moves(&s, &ctx_val, extra_cost, dust_extra_cost, &mut |to, tag, step| {
            let ng = g.saturating_add(step);
            let better = match gbest.get(&to) {
                Some((old, _)) => ng < *old,
                None => true,
            };
            if better {
                seq += 1;
                let nid = states.len();
                let to_pos = to.pos;
                states.push(to.clone());
                tags.push(Some(tag));
                parent.push(Some(id));
                gbest.insert(to, (ng, nid));
                open.push(Reverse((f(ng, h(to_pos)), seq, nid)));
            }
        });
    }
    None
}

/// Convenience: total footprint of a path given the fabric's candidates is
/// not reconstructible after the fact, so paths report their cells directly.
pub fn path_cells<T>(path: &[PathStep<T>]) -> Vec<Pos> {
    path.iter().map(|s| s.pos).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fabric::{Budget, Candidate};
    use std::collections::BTreeSet;

    /// Minimal 2-D fabric: 4-neighbour moves on y=0, blocked set.
    struct Flat {
        blocked: BTreeSet<Pos>,
    }
    impl Fabric for Flat {
        type Memory = ();
        type Tag = char;
        fn start_memory(&self) {}
        fn moves(&self, from: &State<()>, _ctx: &RouteCtx) -> Vec<Candidate<(), char>> {
            [(1, 0), (-1, 0), (0, 1), (0, -1)]
                .iter()
                .map(|(dx, dz)| {
                    let to = from.pos.offset(*dx, 0, *dz);
                    Candidate {
                        to: State { pos: to, mem: () },
                        base_cost: 1,
                        tag: 'h',
                        footprint: vec![to],
                    }
                })
                .collect()
        }
        fn legal(&self, _f: &State<()>, c: &Candidate<(), char>, _ctx: &RouteCtx) -> bool {
            !self.blocked.contains(&c.to.pos) && c.to.pos.x.abs() <= 20 && c.to.pos.z.abs() <= 20
        }
        fn budget(&self) -> Budget {
            Budget::default()
        }
    }

    #[test]
    fn routes_around_a_wall() {
        // Wall at x=2 for z in -3..=3 with a gap at z=4.
        let blocked: BTreeSet<Pos> = (-3..=3).map(|z| Pos::new(2, 0, z)).collect();
        let f = Flat { blocked };
        let req = RouteRequest::new(Pos::new(0, 0, 0), Pos::new(5, 0, 0));
        let path = route(&f, &req, &RouteCtx { net: 0 }, &|_| 0).expect("path");
        assert_eq!(path.first().unwrap().pos, Pos::new(0, 0, 0));
        assert_eq!(path.last().unwrap().pos, Pos::new(5, 0, 0));
        for s in &path {
            assert!(!f.blocked.contains(&s.pos), "path crossed the wall");
        }
    }

    #[test]
    fn route_to_net_including_source_self_satisfies_in_zero_cells() {
        // The trap the Python session hit verbatim: the source port is
        // itself labelled with the target net, so a naive route-to-net
        // returns a zero-length route.
        let f = Flat {
            blocked: BTreeSet::new(),
        };
        let src = Pos::new(0, 0, 0);
        let net = vec![src, Pos::new(6, 0, 0), Pos::new(7, 0, 0)];
        let naive = RouteRequest::to_net_excluding(src, net.clone(), |_| true);
        let path = route(&f, &naive, &RouteCtx { net: 0 }, &|_| 0).expect("path");
        assert_eq!(path.len(), 1, "self-satisfied without laying a cell");

        // Excluding the source's side forces a real route to the far side.
        let fixed = RouteRequest::to_net_excluding(src, net, |p| p.x >= 6);
        let path = route(&f, &fixed, &RouteCtx { net: 0 }, &|_| 0).expect("path");
        assert!(path.len() > 1);
        assert!(path.last().unwrap().pos.x >= 6);
    }

    #[test]
    fn unreachable_returns_none() {
        // Fully enclosed target.
        let mut blocked = BTreeSet::new();
        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            blocked.insert(Pos::new(10 + dx, 0, dz));
        }
        let f = Flat { blocked };
        let req = RouteRequest::new(Pos::new(0, 0, 0), Pos::new(10, 0, 0));
        assert!(route(&f, &req, &RouteCtx { net: 0 }, &|_| 0).is_none());
    }

    #[test]
    fn deterministic_across_runs() {
        let blocked: BTreeSet<Pos> = (-2..=2).map(|z| Pos::new(3, 0, z)).collect();
        let f = Flat { blocked };
        let req = RouteRequest::new(Pos::new(0, 0, 0), Pos::new(6, 0, 1));
        let a = route(&f, &req, &RouteCtx { net: 0 }, &|_| 0).unwrap();
        let b = route(&f, &req, &RouteCtx { net: 0 }, &|_| 0).unwrap();
        let pa: Vec<Pos> = a.iter().map(|s| s.pos).collect();
        let pb: Vec<Pos> = b.iter().map(|s| s.pos).collect();
        assert_eq!(pa, pb);
    }
}
