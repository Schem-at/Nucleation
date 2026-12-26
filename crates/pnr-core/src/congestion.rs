//! Negotiated-congestion `route_all` (PathFinder): route every net, let
//! paths overlap, then iterate rip-up-and-reroute with escalating history
//! costs on contested cells until the solution is conflict-free.
//!
//! The Python prototype routed nets one by one in a hand-tuned order and
//! paid for it across three separate debugging sessions ("tightest nets
//! first" whack-a-mole); negotiation is the scalable replacement and the
//! default entry point here.

use crate::astar::{path_cells, route_with_footprint, PathStep, RouteRequest};
use crate::fabric::{Fabric, RouteCtx};
use crate::grid::Pos;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// One net to route.
#[derive(Clone, Debug)]
pub struct NetReq {
    /// Caller-assigned net id, handed to the fabric via [`RouteCtx`].
    pub net: usize,
    /// The A* request (source, targets, weights).
    pub req: RouteRequest,
}

/// Options for the negotiation loop.
#[derive(Clone, Debug)]
pub struct CongestionOpts {
    /// Maximum rip-up/reroute rounds before giving up.
    pub max_rounds: usize,
    /// History-cost increment added to every contested cell after a round.
    pub history_increment: u32,
    /// Cost added per cell currently claimed by another net's tentative
    /// path (the "present sharing" term).
    pub present_penalty: u32,
}

impl Default for CongestionOpts {
    fn default() -> Self {
        CongestionOpts {
            max_rounds: 40,
            history_increment: 4,
            present_penalty: 6,
        }
    }
}

/// Failure report: which nets could not be routed, and which cells were
/// still contested when the round budget ran out.
#[derive(Clone, Debug)]
pub struct RouteAllError {
    /// Nets for which A* found no path in the final round.
    pub unrouted: Vec<usize>,
    /// Cells still claimed by more than one net after the last round, plus
    /// the caller-declared conflicts of that round.
    pub contested: Vec<Pos>,
}

// Maintain present costs as paths change, instead of recounting every
// other net before each search. A path may visit one position with different
// routing memories. Each visit contributes to cost, while only distinct nets
// count as a conflict at the end of a round.
#[derive(Default)]
struct Usage {
    positions: BTreeMap<usize, Vec<Pos>>,
    /// Positions plus everything the moves between them occupy.
    footprints: BTreeMap<usize, Vec<Pos>>,
    present: HashMap<Pos, u32>,
}

impl Usage {
    fn rip(&mut self, net: usize) {
        self.footprints.remove(&net);
        if let Some(cells) = self.positions.remove(&net) {
            for p in cells {
                let count = self.present.get_mut(&p).expect("routed cell is counted");
                *count -= 1;
                if *count == 0 {
                    self.present.remove(&p);
                }
            }
        }
    }

    fn add(&mut self, net: usize, positions: Vec<Pos>, footprint: Vec<Pos>) {
        debug_assert!(!self.positions.contains_key(&net));
        for &p in &positions {
            *self.present.entry(p).or_default() += 1;
        }
        self.positions.insert(net, positions);
        self.footprints.insert(net, footprint);
    }
}

/// Cells claimed by two or more nets. Repeated visits by one net are legal.
fn shared(claims: &BTreeMap<usize, Vec<Pos>>) -> BTreeSet<Pos> {
    let mut first = HashMap::new();
    let mut shared = BTreeSet::new();
    for (&net, cells) in claims {
        for &p in cells {
            if *first.entry(p).or_insert(net) != net {
                shared.insert(p);
            }
        }
    }
    shared
}

/// Route all nets with negotiated congestion.
///
/// `extra_conflicts` lets the caller declare additional conflicts between
/// tentative paths that plain cell-sharing cannot see — the redstone fabric
/// uses it for electrical adjacency (two dust runs one cell apart short
/// without ever sharing a cell). It receives every net's path positions and
/// returns the cells to penalize. Once those are settled, full move
/// footprints must not overlap either, so the inside of a via needs no
/// declaration.
pub fn route_all<F: Fabric>(
    fabric: &F,
    nets: &[NetReq],
    opts: &CongestionOpts,
    extra_conflicts: &dyn Fn(&BTreeMap<usize, Vec<Pos>>) -> Vec<Pos>,
) -> Result<BTreeMap<usize, Vec<PathStep<F::Tag>>>, RouteAllError> {
    let mut history: BTreeMap<Pos, u32> = BTreeMap::new();
    let mut paths: BTreeMap<usize, Vec<PathStep<F::Tag>>> = BTreeMap::new();
    let mut usage = Usage::default();
    let mut contested = BTreeSet::new();

    for _round in 0..opts.max_rounds {
        let mut unrouted = Vec::new();
        for nr in nets {
            // Rip up this net's previous path before rerouting it.
            usage.rip(nr.net);
            paths.remove(&nr.net);

            let extra = |p: Pos| -> u32 {
                let present = usage.present.get(&p).copied().unwrap_or(0);
                history
                    .get(&p)
                    .copied()
                    .unwrap_or(0)
                    .saturating_add(present.saturating_mul(opts.present_penalty))
            };
            let ctx = RouteCtx { net: nr.net };
            match route_with_footprint(fabric, &nr.req, &ctx, &extra) {
                Some((path, cells)) => {
                    usage.add(nr.net, path_cells(&path), cells);
                    paths.insert(nr.net, path);
                }
                None => unrouted.push(nr.net),
            }
        }

        // Conflicts: cells shared by 2+ nets, plus caller-declared ones.
        contested = shared(&usage.positions);
        contested.extend(extra_conflicts(&usage.positions));
        if contested.is_empty() && unrouted.is_empty() {
            // The heads are apart. A solution also needs the insides of the
            // moves apart, which matters for a via through another net.
            contested = shared(&usage.footprints);
        }

        if contested.is_empty() && unrouted.is_empty() {
            return Ok(paths);
        }
        if contested.is_empty() && !unrouted.is_empty() {
            // No congestion left to negotiate away: genuinely unroutable.
            return Err(RouteAllError {
                unrouted,
                contested: Vec::new(),
            });
        }
        for p in &contested {
            let h = history.entry(*p).or_insert(0);
            *h = h.saturating_add(opts.history_increment);
        }
    }

    // Round budget exhausted: report the residual state.
    let routed: BTreeSet<usize> = paths.keys().copied().collect();
    let unrouted: Vec<usize> = nets
        .iter()
        .map(|n| n.net)
        .filter(|n| !routed.contains(n))
        .collect();
    Err(RouteAllError {
        unrouted,
        contested: contested.into_iter().collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fabric::{Budget, Candidate, State};
    use std::collections::BTreeSet;

    /// Flat fabric with walls; overlap between nets is allowed at search
    /// time (negotiation handles it), walls are hard-illegal.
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
            !self.blocked.contains(&c.to.pos)
                && c.to.pos.x.abs() <= 30
                && c.to.pos.z.abs() <= 30
                && c.to.pos.y == 0
        }
        fn budget(&self) -> Budget {
            Budget::default()
        }
    }

    #[test]
    fn incremental_usage_matches_recount_after_every_rip_and_replacement() {
        let mut usage = Usage::default();
        let mut expected = BTreeMap::new();
        let a = Pos::new(1, 0, 0);
        let b = Pos::new(2, 0, 0);
        let c = Pos::new(3, 0, 0);
        for (net, path) in [
            (7, Some(vec![a, b, a])),
            (9, Some(vec![a, c])),
            (7, Some(vec![c, b])),
            (9, None), // reroute failed, old path must stay ripped
            (9, Some(vec![a])),
            (7, None),
            (9, None),
        ] {
            usage.rip(net);
            expected.remove(&net);
            if let Some(cells) = path {
                usage.add(net, cells.clone(), cells.clone());
                expected.insert(net, cells);
            }
            let mut recount = HashMap::new();
            let mut owners = BTreeMap::new();
            for (&id, cells) in &expected {
                for &p in cells {
                    *recount.entry(p).or_insert(0u32) += 1;
                    owners.entry(p).or_insert_with(BTreeSet::new).insert(id);
                }
            }
            let owned = owners
                .into_iter()
                .filter_map(|(p, nets)| (nets.len() > 1).then_some(p));
            assert_eq!(shared(&usage.positions), owned.collect());
            assert_eq!(usage.present, recount);
            assert_eq!(usage.positions, expected);
            assert_eq!(usage.footprints, expected);
        }
    }

    #[test]
    fn two_nets_negotiate_two_gaps() {
        // A wall with two one-cell gaps; both nets' shortest paths prefer
        // the same (nearer) gap, negotiation must split them.
        let mut blocked = BTreeSet::new();
        for z in -10..=10 {
            if z != 0 && z != 5 {
                blocked.insert(Pos::new(5, 0, z));
            }
        }
        let f = Flat { blocked };
        let nets = vec![
            NetReq {
                net: 0,
                req: RouteRequest::new(Pos::new(0, 0, 0), Pos::new(10, 0, 0)),
            },
            NetReq {
                net: 1,
                req: RouteRequest::new(Pos::new(0, 0, 1), Pos::new(10, 0, 1)),
            },
        ];
        let paths = route_all(&f, &nets, &CongestionOpts::default(), &|_| Vec::new())
            .expect("both nets route");
        let a: BTreeSet<Pos> = paths[&0].iter().map(|s| s.pos).collect();
        let b: BTreeSet<Pos> = paths[&1].iter().map(|s| s.pos).collect();
        assert!(a.is_disjoint(&b), "negotiation left shared cells");
        // One through each gap.
        let gaps_a = a.contains(&Pos::new(5, 0, 0)) as u8 + a.contains(&Pos::new(5, 0, 5)) as u8;
        let gaps_b = b.contains(&Pos::new(5, 0, 0)) as u8 + b.contains(&Pos::new(5, 0, 5)) as u8;
        assert_eq!(gaps_a, 1);
        assert_eq!(gaps_b, 1);
    }

    #[test]
    fn extra_conflicts_forces_spacing() {
        // No walls; declare a conflict whenever two paths run adjacent in z.
        // (This is the electrical-clearance hook the redstone fabric uses.)
        let f = Flat {
            blocked: BTreeSet::new(),
        };
        let nets = vec![
            NetReq {
                net: 0,
                req: RouteRequest::new(Pos::new(0, 0, 0), Pos::new(8, 0, 0)),
            },
            NetReq {
                net: 1,
                req: RouteRequest::new(Pos::new(0, 0, 1), Pos::new(8, 0, 1)),
            },
        ];
        let adjacency = |fp: &BTreeMap<usize, Vec<Pos>>| -> Vec<Pos> {
            let mut out = Vec::new();
            let nets: Vec<(&usize, &Vec<Pos>)> = fp.iter().collect();
            for i in 0..nets.len() {
                for j in i + 1..nets.len() {
                    for a in nets[i].1 {
                        for b in nets[j].1 {
                            // endpoints are pinned; only flag interior cells
                            if a.manhattan(*b) <= 1 && a.x > 0 && a.x < 8 && b.x > 0 && b.x < 8 {
                                out.push(*a);
                                out.push(*b);
                            }
                        }
                    }
                }
            }
            out
        };
        let paths = route_all(&f, &nets, &CongestionOpts::default(), &adjacency).expect("routes");
        // Interior cells of the two paths are never z-adjacent.
        for a in paths[&0]
            .iter()
            .map(|s| s.pos)
            .filter(|p| p.x > 0 && p.x < 8)
        {
            for b in paths[&1]
                .iter()
                .map(|s| s.pos)
                .filter(|p| p.x > 0 && p.x < 8)
            {
                assert!(a.manhattan(b) > 1, "paths {a:?} and {b:?} touch");
            }
        }
    }

    #[test]
    fn truly_unroutable_reports_unrouted() {
        let mut blocked = BTreeSet::new();
        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            blocked.insert(Pos::new(20 + dx, 0, dz));
        }
        let f = Flat { blocked };
        let nets = vec![NetReq {
            net: 7,
            req: RouteRequest::new(Pos::new(0, 0, 0), Pos::new(20, 0, 0)),
        }];
        let err = route_all(&f, &nets, &CongestionOpts::default(), &|_| Vec::new())
            .expect_err("unroutable");
        assert_eq!(err.unrouted, vec![7]);
    }
}
