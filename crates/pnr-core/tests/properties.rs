//! Seeded property tests: every algorithm against a brute-force oracle on
//! small random instances. The generator is in-file so the crate keeps its
//! zero-dependency promise in tests too.

use pnr_core::anneal::{anneal, AnnealProblem, Schedule, SplitMix64};
use pnr_core::color::{color_count, color_intervals, Interval};
use pnr_core::fabric::{Budget, Candidate, Fabric, RouteCtx, State};
use pnr_core::netcheck::find_shorts;
use pnr_core::sta::DelayGraph;
use pnr_core::unionfind::UnionFind;
use pnr_core::{route, route_all, Aabb, CongestionOpts, NetReq, Pos, RouteRequest};
use std::collections::{BTreeMap, BTreeSet};

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 >> 8
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// Unit-step grid with random walls and a random non-negative price per cell.
struct Maze {
    bounds: Aabb,
    walls: BTreeSet<Pos>,
    price: BTreeMap<Pos, u32>,
}

const STEPS: [(i32, i32, i32); 6] = [
    (1, 0, 0),
    (-1, 0, 0),
    (0, 0, 1),
    (0, 0, -1),
    (0, 1, 0),
    (0, -1, 0),
];

impl Maze {
    fn random(rng: &mut Rng, size: (i32, i32, i32), wall_percent: usize) -> Self {
        let bounds = Aabb::new(
            Pos::new(0, 0, 0),
            Pos::new(size.0 - 1, size.1 - 1, size.2 - 1),
        );
        let (mut walls, mut price) = (BTreeSet::new(), BTreeMap::new());
        for x in 0..size.0 {
            for y in 0..size.1 {
                for z in 0..size.2 {
                    if rng.below(100) < wall_percent {
                        walls.insert(Pos::new(x, y, z));
                    } else {
                        price.insert(Pos::new(x, y, z), rng.below(6) as u32);
                    }
                }
            }
        }
        Maze {
            bounds,
            walls,
            price,
        }
    }

    fn cell(&self, rng: &mut Rng) -> Pos {
        let m = self.bounds.max;
        Pos::new(
            rng.below(m.x as usize + 1) as i32,
            rng.below(m.y as usize + 1) as i32,
            rng.below(m.z as usize + 1) as i32,
        )
    }

    fn open(&self, p: Pos) -> bool {
        self.bounds.contains(p) && !self.walls.contains(&p)
    }

    /// Cheapest cost to any target by relaxing every edge until nothing moves.
    fn cheapest(&self, src: Pos, dsts: &BTreeSet<Pos>) -> Option<u64> {
        let mut best = BTreeMap::from([(src, 0u64)]);
        loop {
            let mut changed = false;
            for (p, g) in best.clone() {
                for (dx, dy, dz) in STEPS {
                    let q = p.offset(dx, dy, dz);
                    if !self.open(q) {
                        continue;
                    }
                    let ng = g + 1 + u64::from(self.price[&q]);
                    if best.get(&q).is_none_or(|old| ng < *old) {
                        best.insert(q, ng);
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
        dsts.iter().filter_map(|d| best.get(d).copied()).min()
    }
}

impl Fabric for Maze {
    type Memory = ();
    type Tag = ();

    fn start_memory(&self) {}

    fn moves(&self, from: &State<()>, _: &RouteCtx) -> Vec<Candidate<(), ()>> {
        STEPS
            .iter()
            .map(|&(dx, dy, dz)| {
                let pos = from.pos.offset(dx, dy, dz);
                Candidate {
                    to: State { pos, mem: () },
                    base_cost: 1,
                    tag: (),
                    footprint: vec![pos],
                }
            })
            .collect()
    }

    fn legal(&self, _: &State<()>, c: &Candidate<(), ()>, _: &RouteCtx) -> bool {
        self.open(c.to.pos)
    }

    fn budget(&self) -> Budget {
        Budget::default()
    }
}

#[test]
fn admissible_a_star_matches_exhaustive_relaxation() {
    let (mut found, mut blocked) = (0, 0);
    for seed in 0..400 {
        let mut rng = Rng::new(seed);
        let size = (
            1 + rng.below(7) as i32,
            1 + rng.below(3) as i32,
            1 + rng.below(7) as i32,
        );
        let walls = rng.below(45);
        let maze = Maze::random(&mut rng, size, walls);
        let src = maze.cell(&mut rng);
        let mut req = RouteRequest::new(src, maze.cell(&mut rng));
        for _ in 0..rng.below(3) {
            req.dsts.insert(maze.cell(&mut rng));
        }
        // The default weight trades optimality for speed. Weight one is exact.
        (req.eps_num, req.eps_den) = (1, 1);
        let price = |p: Pos| maze.price.get(&p).copied().unwrap_or(0);
        let ctx = RouteCtx { net: 0 };
        let path = route(&maze, &req, &ctx, &price);
        let want = maze.cheapest(src, &req.dsts);
        let Some(path) = path else {
            assert_eq!(want, None, "seed {seed}: missed an existing route");
            blocked += 1;
            continue;
        };
        assert_eq!(path[0].pos, src);
        assert!(req.dsts.contains(&path.last().unwrap().pos));
        for w in path.windows(2) {
            assert_eq!(w[0].pos.manhattan(w[1].pos), 1, "seed {seed}");
            assert!(maze.open(w[1].pos), "seed {seed}");
        }
        let cost: u64 = path[1..].iter().map(|s| 1 + u64::from(price(s.pos))).sum();
        assert_eq!(Some(cost), want, "seed {seed}");

        // The weighted default may cost more, but never beyond its bound.
        (req.eps_num, req.eps_den) = (13, 10);
        let quick = route(&maze, &req, &ctx, &price).expect("same reachability");
        let quick: u64 = quick[1..].iter().map(|s| 1 + u64::from(price(s.pos))).sum();
        assert!(quick * 10 <= cost * 13, "seed {seed}: {quick} vs {cost}");
        found += 1;
    }
    assert!(
        found > 100 && blocked > 30,
        "{found} found, {blocked} blocked"
    );
}

#[test]
fn negotiated_routes_are_legal_disjoint_and_repeatable() {
    let mut solved = 0;
    for seed in 0..60 {
        let mut rng = Rng::new(seed);
        let maze = Maze::random(&mut rng, (7, 2, 7), 8);
        let mut used = BTreeSet::new();
        let mut nets = Vec::new();
        while nets.len() < 4 {
            let (a, b) = (maze.cell(&mut rng), maze.cell(&mut rng));
            if maze.open(a) && maze.open(b) && a != b && !used.contains(&a) && !used.contains(&b) {
                used.extend([a, b]);
                nets.push(NetReq {
                    net: nets.len() * 3 + 1,
                    req: RouteRequest::new(a, b),
                });
            }
        }
        let run = || {
            route_all(&maze, &nets, &CongestionOpts::default(), &|_| Vec::new())
                .map(|paths| {
                    paths
                        .into_iter()
                        .map(|(n, p)| (n, p.iter().map(|s| s.pos).collect::<Vec<_>>()))
                        .collect::<BTreeMap<_, _>>()
                })
                .map_err(|e| (e.unrouted, e.contested))
        };
        let first = run();
        assert_eq!(first, run(), "seed {seed} is not repeatable");
        match first {
            Ok(paths) => {
                let mut owner = BTreeMap::new();
                for nr in &nets {
                    let path = &paths[&nr.net];
                    assert_eq!(path[0], nr.req.src);
                    assert!(nr.req.dsts.contains(path.last().unwrap()));
                    for p in path {
                        assert!(maze.open(*p));
                        assert_eq!(*owner.entry(*p).or_insert(nr.net), nr.net, "seed {seed}");
                    }
                }
                solved += 1;
            }
            Err((unrouted, contested)) => {
                assert!(!unrouted.is_empty() || !contested.is_empty(), "seed {seed}")
            }
        }
    }
    assert!(solved > 30, "only {solved} instances solved");
}

/// Horizontal steps plus a two-ahead vertical hop that fills a whole column.
struct Vias {
    bounds: Aabb,
    /// Extra cost of a hop landing on this column, to steer the first round.
    toll: BTreeMap<(i32, i32), u32>,
}

impl Fabric for Vias {
    type Memory = ();
    type Tag = ();

    fn start_memory(&self) {}

    fn moves(&self, from: &State<()>, _: &RouteCtx) -> Vec<Candidate<(), ()>> {
        let p = from.pos;
        let mut out = Vec::new();
        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            for dy in [0, 4, -4] {
                let pos = p.offset(dx, dy, dz);
                let footprint = (dy.min(0)..=dy.max(0))
                    .map(|k| Pos::new(pos.x, p.y + k, pos.z))
                    .collect();
                out.push(Candidate {
                    to: State { pos, mem: () },
                    base_cost: if dy == 0 {
                        1
                    } else {
                        5 + self.toll.get(&(pos.x, pos.z)).copied().unwrap_or(0)
                    },
                    tag: (),
                    footprint,
                });
            }
        }
        out
    }

    fn legal(&self, _: &State<()>, c: &Candidate<(), ()>, _: &RouteCtx) -> bool {
        c.footprint.iter().all(|p| self.bounds.contains(*p))
    }

    fn budget(&self) -> Budget {
        Budget::default()
    }
}

#[test]
fn a_via_contests_its_whole_column() {
    // One net crosses at y = 2 through the only cheap column of the other's
    // hop from y = 0 to y = 4. No path position is ever shared, so counting
    // positions alone calls the short a clean solution.
    let fabric = Vias {
        bounds: Aabb::new(Pos::new(0, 0, 0), Pos::new(4, 6, 4)),
        toll: (0..5)
            .flat_map(|x| (0..5).map(move |z| ((x, z), 30)))
            .filter(|(c, _)| *c != (2, 2))
            .collect(),
    };
    let nets = [
        (0, Pos::new(0, 0, 2), Pos::new(4, 4, 2)),
        (1, Pos::new(2, 2, 0), Pos::new(2, 2, 4)),
    ]
    .map(|(net, src, dst)| NetReq {
        net,
        req: RouteRequest::new(src, dst),
    });
    let paths = route_all(&fabric, &nets, &CongestionOpts::default(), &|_| Vec::new())
        .expect("there is room for both");
    let cells = |net: usize| -> BTreeSet<Pos> {
        let mut out = BTreeSet::from([paths[&net][0].pos]);
        for w in paths[&net].windows(2) {
            let (a, b) = (w[0].pos, w[1].pos);
            out.extend((a.y.min(b.y)..=a.y.max(b.y)).map(|y| Pos::new(b.x, y, b.z)));
        }
        out
    };
    let shared: Vec<_> = cells(0).intersection(&cells(1)).copied().collect();
    assert!(shared.is_empty(), "nets short at {shared:?}");
}

#[test]
fn exhausted_negotiation_names_declared_conflicts() {
    // The two rows never share a cell, only the caller's adjacency rule fails.
    let maze = Maze {
        bounds: Aabb::new(Pos::new(0, 0, 0), Pos::new(3, 0, 1)),
        walls: BTreeSet::new(),
        price: BTreeMap::new(),
    };
    let nets = [0, 1].map(|z| NetReq {
        net: z as usize,
        req: RouteRequest::new(Pos::new(0, 0, z), Pos::new(3, 0, z)),
    });
    let opts = CongestionOpts {
        max_rounds: 3,
        ..Default::default()
    };
    let e = route_all(&maze, &nets, &opts, &|_| vec![Pos::new(1, 0, 0)]).unwrap_err();
    assert_eq!(e.unrouted, Vec::<usize>::new());
    assert_eq!(e.contested, vec![Pos::new(1, 0, 0)]);
}

#[test]
fn extreme_congestion_weights_saturate() {
    // Both nets must cross the single gap, so its price grows every round.
    let maze = Maze {
        bounds: Aabb::new(Pos::new(0, 0, 0), Pos::new(2, 0, 2)),
        walls: BTreeSet::from([Pos::new(1, 0, 0), Pos::new(1, 0, 2)]),
        price: BTreeMap::new(),
    };
    let nets = [0, 2].map(|z| NetReq {
        net: z as usize,
        req: RouteRequest::new(Pos::new(0, 0, z), Pos::new(2, 0, z)),
    });
    let opts = CongestionOpts {
        max_rounds: 6,
        history_increment: u32::MAX,
        present_penalty: u32::MAX,
    };
    let e = route_all(&maze, &nets, &opts, &|_| Vec::new()).unwrap_err();
    assert!(e.contested.contains(&Pos::new(1, 0, 1)));
}

#[test]
fn manhattan_saturates_at_the_corners_of_the_grid() {
    let (lo, hi) = (i32::MIN, i32::MAX);
    assert_eq!(
        Pos::new(lo, lo, lo).manhattan(Pos::new(hi, hi, hi)),
        u32::MAX
    );
}

#[test]
fn interval_colouring_is_valid_and_optimal() {
    for seed in 0..2_000 {
        let mut rng = Rng::new(seed);
        let items: Vec<_> = (0..rng.below(9))
            .map(|i| {
                let lo = rng.below(14) as i64 - 7;
                Interval {
                    // Ids need not be unique or sorted.
                    id: rng.below(3) * i,
                    lo,
                    hi: lo + rng.below(6) as i64,
                }
            })
            .collect();
        let colors = color_intervals(&items);
        assert_eq!(colors.len(), items.len());
        for (i, a) in items.iter().enumerate() {
            for (j, b) in items.iter().enumerate().skip(i + 1) {
                if a.lo <= b.hi && b.lo <= a.hi {
                    assert_ne!(colors[i], colors[j], "seed {seed}: {a:?} {b:?}");
                }
            }
        }
        // Closed intervals: the clique number is the depth at some left end.
        let depth = items
            .iter()
            .map(|a| {
                items
                    .iter()
                    .filter(|b| b.lo <= a.lo && a.lo <= b.hi)
                    .count()
            })
            .max()
            .unwrap_or(0);
        assert_eq!(color_count(&colors), depth, "seed {seed}");
    }
}

#[test]
fn union_find_matches_naive_relabelling() {
    for seed in 0..300 {
        let mut rng = Rng::new(seed);
        let n = 1 + rng.below(24);
        let mut naive: Vec<usize> = (0..n).collect();
        let mut uf = UnionFind::new();
        for k in 0..n {
            uf.find(&k);
        }
        for _ in 0..rng.below(40) {
            let (a, b) = (rng.below(n), rng.below(n));
            uf.union(&a, &b);
            let (from, to) = (naive[a], naive[b]);
            for c in &mut naive {
                if *c == from {
                    *c = to;
                }
            }
            let (p, q) = (rng.below(n), rng.below(n));
            assert_eq!(uf.same(&p, &q), naive[p] == naive[q], "seed {seed}");
        }
        let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for (k, c) in naive.iter().enumerate() {
            groups.entry(*c).or_default().push(k);
        }
        let mut want: Vec<_> = groups.into_values().collect();
        let mut got: Vec<_> = uf.components().into_values().collect();
        want.sort();
        got.sort();
        assert_eq!(got, want, "seed {seed}");
    }
}

#[test]
fn shorts_match_a_flood_fill_and_name_the_labels_on_the_witnesses() {
    let mut seen = 0;
    for seed in 0..500 {
        let mut rng = Rng::new(seed);
        let n = 2 + rng.below(10);
        let nodes: Vec<usize> = (0..n).collect();
        let mut adj = vec![Vec::new(); n];
        for _ in 0..rng.below(n + 2) {
            // Only one direction is reported, as the docs allow.
            let (a, b) = (rng.below(n), rng.below(n));
            adj[a].push(b);
        }
        let labels: Vec<Option<usize>> = (0..n)
            .map(|_| (rng.below(3) > 0).then(|| rng.below(5)))
            .collect();
        let aliases: Vec<(usize, usize)> = (0..rng.below(3))
            .map(|_| (rng.below(5), rng.below(5)))
            .collect();

        let merge = |pairs: &mut dyn Iterator<Item = (usize, usize)>, len: usize| {
            let mut class: Vec<usize> = (0..len).collect();
            for (a, b) in pairs {
                let (from, to) = (class[a], class[b]);
                for c in &mut class {
                    if *c == from {
                        *c = to;
                    }
                }
            }
            class
        };
        let mut edges = adj
            .iter()
            .enumerate()
            .flat_map(|(a, v)| v.iter().map(move |b| (a, *b)));
        let comp = merge(&mut edges, n);
        let class = merge(&mut aliases.iter().copied(), 5);
        let mut bad = BTreeSet::new();
        for a in 0..n {
            for b in 0..n {
                if let (Some(la), Some(lb)) = (labels[a], labels[b]) {
                    if comp[a] == comp[b] && class[la] != class[lb] {
                        bad.insert(comp[a]);
                    }
                }
            }
        }

        let shorts = find_shorts(&nodes, |k| adj[*k].clone(), |k| labels[*k], &aliases);
        let hit: BTreeSet<usize> = shorts.iter().map(|s| comp[s.at_a]).collect();
        assert_eq!(hit, bad, "seed {seed}");
        assert_eq!(shorts.len(), bad.len(), "seed {seed}: one per component");
        for s in &shorts {
            assert_eq!(comp[s.at_a], comp[s.at_b], "seed {seed}");
            assert_eq!(labels[s.at_a], Some(s.label_a), "seed {seed}: {s:?}");
            assert_eq!(labels[s.at_b], Some(s.label_b), "seed {seed}: {s:?}");
            assert!(s.label_a < s.label_b, "seed {seed}: {s:?}");
            assert_ne!(class[s.label_a], class[s.label_b], "seed {seed}");
        }
        seen += shorts.len();
    }
    assert!(seen > 100, "only {seen} shorts generated");
}

#[test]
fn arrivals_match_brute_force_longest_paths() {
    fn longest(edges: &[(usize, usize, u32)], sources: &[(usize, u64)], v: usize) -> Option<u64> {
        let here = sources.iter().filter(|s| s.0 == v).map(|s| s.1).max();
        let via = edges
            .iter()
            .filter(|e| e.1 == v)
            .filter_map(|&(u, _, d)| Some(longest(edges, sources, u)? + u64::from(d)))
            .max();
        here.max(via)
    }
    for seed in 0..500 {
        let mut rng = Rng::new(seed);
        let n = 1 + rng.below(8);
        // Shuffled names: topological order must not follow node numbers.
        let mut name: Vec<usize> = (0..n).collect();
        for i in (1..n).rev() {
            name.swap(i, rng.below(i + 1));
        }
        let mut edges = Vec::new();
        for _ in 0..rng.below(2 * n) {
            let (a, b) = (rng.below(n), rng.below(n));
            if a != b {
                edges.push((name[a.min(b)], name[a.max(b)], rng.below(9) as u32));
            }
        }
        let sources: Vec<(usize, u64)> = (0..1 + rng.below(3))
            .map(|_| (rng.below(n), rng.below(12) as u64))
            .collect();
        let mut g = DelayGraph::new(n);
        for &(a, b, d) in &edges {
            g.edge(a, b, d);
        }
        let r = g.analyze(&sources).expect("built acyclic");
        for v in 0..n {
            let want = longest(&edges, &sources, v);
            assert_eq!(r.arrival[v], want, "seed {seed} node {v}");
            assert_eq!(
                r.slack(&[(v, 10)]),
                vec![(v, want.map(|a| 10 - a as i64))],
                "seed {seed} node {v}"
            );
            if want.is_none() {
                continue;
            }
            // The reported path has to add up to the reported arrival.
            let path = r.critical_path(v);
            let start = sources
                .iter()
                .filter(|s| s.0 == path[0])
                .map(|s| s.1)
                .max()
                .expect("a critical path starts at a source");
            let total: u64 = path
                .windows(2)
                .map(|w| {
                    let d = edges.iter().filter(|e| (e.0, e.1) == (w[0], w[1]));
                    u64::from(d.map(|e| e.2).max().expect("path follows edges"))
                })
                .sum();
            assert_eq!(Some(start + total), want, "seed {seed} node {v}");
        }
    }
}

#[test]
fn a_cycle_is_reported_with_all_its_members() {
    for seed in 0..200 {
        let mut rng = Rng::new(seed);
        let n = 3 + rng.below(6);
        let len = 1 + rng.below(n);
        let mut g = DelayGraph::new(n);
        for i in 0..len {
            g.edge(i, (i + 1) % len, 1);
        }
        for _ in 0..rng.below(4) {
            g.edge(rng.below(n), rng.below(n), 1);
        }
        let e = g.analyze(&[(0, 0)]).unwrap_err();
        for member in 0..len {
            assert!(e.nodes.contains(&member), "seed {seed}: {e:?}");
        }
    }
}

#[test]
fn wide_timing_graphs_stay_near_linear() {
    // Every leaf is ready at once. Re-sorting the ready list per node made
    // this quadratic.
    let n = 200_000;
    let mut g = DelayGraph::new(n);
    for v in 1..n {
        g.edge(0, v, 1);
    }
    let r = g.analyze(&[(0, 5)]).unwrap();
    assert_eq!(r.arrival[n - 1], Some(6));
}

#[test]
fn timing_saturates_instead_of_wrapping() {
    let mut g = DelayGraph::new(2);
    g.edge(0, 1, 7);
    let r = g.analyze(&[(0, u64::MAX - 1)]).unwrap();
    assert_eq!(r.arrival[1], Some(u64::MAX));
    let r = g.analyze(&[(0, 0)]).unwrap();
    // An unconstrained sink is commonly written as the largest requirement.
    assert_eq!(r.slack(&[(1, u64::MAX)]), vec![(1, Some(i64::MAX))]);
    let late = g.analyze(&[(0, u64::MAX - 7)]).unwrap();
    assert_eq!(late.slack(&[(1, 0)]), vec![(1, Some(i64::MIN))]);
}

/// Order items to minimise the total weighted position.
struct Ordering(Vec<f64>);

impl AnnealProblem for Ordering {
    type State = Vec<usize>;
    type Move = (usize, usize);

    fn propose(&self, s: &Vec<usize>, rng: &mut SplitMix64) -> Option<(usize, usize)> {
        Some((rng.gen_range(s.len()), rng.gen_range(s.len())))
    }

    fn apply(&self, s: &Vec<usize>, &(a, b): &(usize, usize)) -> Vec<usize> {
        let mut s = s.clone();
        s.swap(a, b);
        s
    }

    fn cost(&self, s: &Vec<usize>) -> f64 {
        s.iter()
            .enumerate()
            .map(|(i, k)| i as f64 * self.0[*k])
            .sum()
    }

    // Item zero may never come last.
    fn feasible(&self, s: &Vec<usize>) -> bool {
        s.last() != Some(&0)
    }
}

#[test]
fn annealing_repeats_for_a_seed_and_reports_a_consistent_best() {
    for seed in 0..20 {
        let mut rng = Rng::new(seed);
        let p = Ordering((0..6).map(|_| rng.below(50) as f64).collect());
        let init: Vec<usize> = (0..6).collect();
        let schedule = Schedule {
            steps_per_temp: 40,
            ..Default::default()
        };
        let a = anneal(&p, init.clone(), &schedule, seed);
        let b = anneal(&p, init.clone(), &schedule, seed);
        assert_eq!(a.best, b.best);
        assert_eq!(a.best_cost.to_bits(), b.best_cost.to_bits());
        assert_eq!((a.accepted, a.proposed), (b.accepted, b.proposed));
        assert_eq!(a.best_cost, p.cost(&a.best));
        assert!(p.feasible(&a.best) && a.best_cost <= p.cost(&init));
        assert!(a.accepted <= a.proposed);
    }
}

#[test]
fn annealing_ends_when_the_temperature_stops_falling() {
    let p = Ordering(vec![3., 1., 2.]);
    for (t0, cooling, t_min) in [
        (10., 1., 1e-3),
        (10., 1.5, 1e-3),
        (f64::INFINITY, 0.9, 1e-3),
        // Cooling underflows to the smallest subnormal and sticks there.
        (10., 0.9, 0.),
        (10., 0.9, -1.),
    ] {
        let schedule = Schedule {
            t0,
            cooling,
            steps_per_temp: 1,
            t_min,
        };
        let r = anneal(&p, vec![0, 1, 2], &schedule, 7);
        assert!(r.proposed >= 1, "{schedule:?}");
    }
}
