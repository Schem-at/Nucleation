//! Self-contained macro benchmarks for the interpreter, the compiled tick
//! engine, the native tick graph and the hybrid engine.
//!
//! Every engine case is checked block-for-block against interpreted `mc-tick`
//! before it is timed, and the reported figure is the *minimum* over short
//! samples, which stays stable on a machine that is also running builds.
//!
//! Usage:
//!   cargo run --release -p mc-tick-jit --features mc-tick/live-wire-plans \
//!     --example deep_bench -- [case-substring] [samples]

use std::collections::BTreeMap;
use std::time::Instant;

use mc_tick::{intern_companions, register_all, Bounds, Pos, Simulation, StateId};
use mc_tick_jit::{HybridStepOutcome, HybridTickGraph, NativeTickGraph, TickGraph};

const MAX_JIT: usize = 4096;

#[derive(Default)]
struct Build {
    blocks: BTreeMap<(i32, i32, i32), String>,
    levers: Vec<Pos>,
}

impl Build {
    fn put(&mut self, x: i32, y: i32, z: i32, desc: &str) {
        self.blocks.insert((x, y, z), format!("minecraft:{desc}"));
    }

    /// A block with stone under it.
    fn on_floor(&mut self, x: i32, y: i32, z: i32, desc: &str) {
        self.put(x, y - 1, z, "stone");
        self.put(x, y, z, desc);
    }

    fn lever(&mut self, x: i32, y: i32, z: i32) {
        self.on_floor(x, y, z, "lever[face=floor,facing=east,powered=false]");
        self.levers.push(Pos::new(x, y, z));
    }

    /// A two-repeater ring whose output is dust at `(x + 2, y, z)`. An observer on the lever at
    /// `x - 2` drops a pulse into it, so one press starts it for good.
    fn clock(&mut self, x: i32, y: i32, z: i32, delays: (i32, i32)) {
        let wire = |n: &str, e: &str, s: &str, w: &str| {
            format!("redstone_wire[east={e},north={n},power=0,south={s},west={w}]")
        };
        let repeater = |facing: &str, delay: i32| {
            format!("repeater[delay={delay},facing={facing},locked=false,powered=false]")
        };
        self.lever(x - 2, y, z);
        self.on_floor(x - 1, y, z, "observer[facing=west,powered=false]");
        self.on_floor(x, y, z, &wire("none", "side", "side", "side"));
        self.on_floor(x + 1, y, z, &repeater("west", delays.0));
        self.on_floor(x + 2, y, z, &wire("none", "side", "side", "side"));
        self.on_floor(x + 2, y, z + 1, &wire("side", "none", "none", "side"));
        self.on_floor(x + 1, y, z + 1, &repeater("east", delays.1));
        self.on_floor(x, y, z + 1, &wire("side", "side", "none", "none"));
    }

    fn sim(&self) -> Simulation {
        let (mut lo, mut hi) = ([i32::MAX; 3], [i32::MIN; 3]);
        for &(x, y, z) in self.blocks.keys() {
            for (axis, v) in [x, y, z].into_iter().enumerate() {
                lo[axis] = lo[axis].min(v - 3);
                hi[axis] = hi[axis].max(v + 3);
            }
        }
        let bounds = Bounds::new(Pos::new(lo[0], lo[1], lo[2]), Pos::new(hi[0], hi[1], hi[2]));
        let mut sim = Simulation::new(bounds);
        let ids: Vec<StateId> = self
            .blocks
            .values()
            .map(|d| sim.registry_mut().intern(d).expect("intern"))
            .collect();
        intern_companions(sim.registry_mut());
        let mut table = std::mem::take(sim.behaviours_mut());
        let unknown = register_all(sim.registry_mut(), &mut table);
        *sim.behaviours_mut() = table;
        drop(unknown);
        for (&(x, y, z), id) in self.blocks.keys().zip(ids) {
            sim.world_mut().set(Pos::new(x, y, z), id);
        }
        sim.set_rng_seed(0);
        sim
    }
}

/// Independent clocks, each feeding `stages` alternating repeaters, dust and
/// comparators, with a torch inverter at the end.
fn clock_lanes(lanes: i32, stages: i32) -> Build {
    let mut b = Build::default();
    for lane in 0..lanes {
        let z = lane * 3;
        b.clock(0, 1, z, [(1, 1), (2, 1), (2, 2), (4, 4)][lane as usize % 4]);
        for s in 0..stages {
            let x = 3 + s;
            match s % 4 {
                0 => {
                    let delay = (lane + s) % 4 + 1;
                    let d =
                        format!("repeater[delay={delay},facing=west,locked=false,powered=false]");
                    b.on_floor(x, 1, z, &d);
                }
                2 => b.on_floor(
                    x,
                    1,
                    z,
                    "comparator[facing=west,mode=compare,powered=false]",
                ),
                _ => b.on_floor(
                    x,
                    1,
                    z,
                    "redstone_wire[east=side,north=none,power=0,south=none,west=side]",
                ),
            }
        }
        let x = 3 + stages;
        b.on_floor(
            x,
            1,
            z,
            "repeater[delay=1,facing=west,locked=false,powered=false]",
        );
        b.put(x + 1, 1, z, "stone");
        b.put(x + 2, 1, z, "redstone_wall_torch[facing=east,lit=true]");
        b.on_floor(x + 3, 1, z, "redstone_lamp[lit=true]");
    }
    b
}

/// `clock_lanes`, plus sticky pistons on their own slow clocks, each moving a
/// block that an observer watches, so the dynamic side never goes idle.
fn hybrid_pistons(lanes: i32, stages: i32, pistons: i32) -> Build {
    let mut b = clock_lanes(lanes, stages);
    for p in 0..pistons {
        let z = lanes * 3 + 6 + p * 6;
        b.clock(0, 1, z, (4, 4));
        for x in 3..7 {
            b.on_floor(
                x,
                1,
                z,
                "repeater[delay=4,facing=west,locked=false,powered=false]",
            );
        }
        b.on_floor(7, 1, z, "sticky_piston[extended=false,facing=east]");
        b.on_floor(8, 1, z, "slime_block");
        b.on_floor(9, 1, z, "air");
    }
    b
}

/// The least there is to compile: a comparator that subtracts its own output, and what it drives.
/// With `piston`, most of the work is the interpreter's.
fn small(piston: bool) -> Build {
    let mut b = Build::default();
    b.lever(0, 1, 0);
    b.on_floor(1, 1, 0, "comparator[facing=west,mode=subtract,powered=false]");
    let wire = |n: &str, e: &str, s: &str, w: &str| {
        format!("redstone_wire[east={e},north={n},power=0,south={s},west={w}]")
    };
    b.on_floor(2, 1, 0, &wire("none", "side", "side", "side"));
    b.on_floor(2, 1, 1, &wire("side", "none", "none", "side"));
    b.on_floor(1, 1, 1, &wire("side", "side", "none", "side"));
    b.on_floor(3, 1, 0, &wire("none", "side", "none", "side"));
    b.on_floor(4, 1, 0, "repeater[delay=1,facing=west,locked=false,powered=false]");
    if piston {
        b.on_floor(5, 1, 0, "piston[extended=false,facing=east]");
        b.on_floor(6, 1, 0, "air");
    } else {
        b.on_floor(5, 1, 0, "redstone_lamp[lit=false]");
    }
    b
}

/// Static logic whose every lane ends in a piston: the seam is as wide as the logic.
fn hybrid_wide_seam(lanes: i32) -> Build {
    let mut b = Build::default();
    for lane in 0..lanes {
        let z = lane * 4;
        b.clock(0, 1, z, (4, 4));
        for x in 3..15 {
            b.on_floor(
                x,
                1,
                z,
                "repeater[delay=2,facing=west,locked=false,powered=false]",
            );
        }
        b.on_floor(15, 1, z, "piston[extended=false,facing=east]");
        b.on_floor(16, 1, z, "stone");
    }
    b
}

fn diffs(a: &Simulation, b: &Simulation, wires: bool) -> usize {
    let bounds = a.world().bounds();
    assert_eq!(bounds, b.world().bounds(), "worlds must share bounds");
    let (sa, sb) = (a.world().states_slice(), b.world().states_slice());
    sa.iter()
        .zip(sb)
        .filter(|(x, y)| {
            if x == y {
                return false;
            }
            let (dx, dy) = (a.registry().descriptor(**x), b.registry().descriptor(**y));
            dx != dy && (wires || !dx.unwrap_or("").starts_with("minecraft:redstone_wire"))
        })
        .count()
}

fn best_ns(samples: usize, mut run: impl FnMut() -> u128) -> f64 {
    (0..samples).map(|_| run()).min().unwrap_or(0) as f64
}

fn report(case: &str, engine: &str, ticks: u64, ns: f64, diff: usize, note: &str) {
    println!(
        "{case:<24} {engine:<12} {:>12.0} TPS {:>10.1} ns/tick  diffs={diff} {note}",
        ticks as f64 * 1e9 / ns,
        ns / ticks as f64
    );
    assert_eq!(diff, 0, "{case}/{engine} diverged from interpreted mc-tick");
}

const PARITY_TICKS: u64 = 600;

fn interpreted(b: &Build, ticks: u64) -> Simulation {
    let mut sim = b.sim();
    sim.set_compiled_tick_suppressed(true);
    for &l in &b.levers {
        sim.use_block(l);
    }
    for _ in 0..ticks {
        sim.step();
    }
    sim
}

/// Blocks changed per tick once the clocks run. An idle circuit would time nothing.
fn activity(b: &Build) -> f64 {
    let mut sim = interpreted(b, 64);
    let mut before = sim.world().states_slice().to_vec();
    let mut changed = 0;
    for _ in 0..64 {
        sim.step();
        let now = sim.world().states_slice();
        changed += before.iter().zip(now).filter(|(a, b)| a != b).count();
        before.copy_from_slice(now);
    }
    changed as f64 / 64.0
}

fn bench_logic(case: &str, b: &Build, samples: usize, pure: bool) {
    let live = activity(b);
    println!(
        "{case:<24} {live:.0} of {} blocks change per tick",
        b.blocks.len()
    );
    assert!(
        live >= b.levers.len() as f64,
        "{case}: the clocks do not run"
    );
    let reference = interpreted(b, PARITY_TICKS);

    let mut sim = interpreted(b, 64);
    let n = 2_000;
    let ns = best_ns(samples, || {
        let t = Instant::now();
        for _ in 0..n {
            sim.step();
        }
        t.elapsed().as_nanos()
    });
    report(case, "interpreted", n, ns, 0, "");

    let start = || {
        let mut sim = b.sim();
        for &l in &b.levers {
            sim.use_block(l);
        }
        sim
    };
    let mut check = start();
    check.run(PARITY_TICKS);
    let d = diffs(&reference, &check, true);
    let mut sim = start();
    sim.run(64);
    let n = 5_000;
    let ns = best_ns(samples, || {
        let t = Instant::now();
        sim.run(n);
        t.elapsed().as_nanos()
    });
    report(case, "sim.run", n, ns, d, "");

    if pure {
        let graph = TickGraph::compile(&b.sim())
            .and_then(|g| g.optimize_hot_layout(&b.levers, 64))
            .expect("tick graph");
        let start = || {
            let mut g = graph.clone();
            for &l in &b.levers {
                g.use_block(l).expect("lever");
            }
            g
        };
        let mut check = start();
        check.run(PARITY_TICKS);
        let mut out = b.sim();
        check.sync_to_sim(&mut out);
        let d = diffs(&reference, &out, false);
        let mut g = start();
        g.run(64);
        let n = 50_000;
        let ns = best_ns(samples, || {
            let t = Instant::now();
            g.run(n);
            t.elapsed().as_nanos()
        });
        report(case, "tick_graph", n, ns, d, "");

        let start = || {
            let mut g = NativeTickGraph::compile(graph.clone(), MAX_JIT).expect("native");
            for &l in &b.levers {
                g.use_block(l).expect("lever");
            }
            g
        };
        let mut check = start();
        check.run(PARITY_TICKS);
        let mut out = b.sim();
        check.sync_to_sim(&mut out);
        let d = diffs(&reference, &out, false);
        let mut g = start();
        g.run(64);
        let ns = best_ns(samples, || {
            let t = Instant::now();
            g.run(n);
            t.elapsed().as_nanos()
        });
        report(
            case,
            "native",
            n,
            ns,
            d,
            &format!("nodes={}", g.node_count()),
        );
    }
    bench_hybrid(case, b, &reference, samples);
}

fn bench_hybrid(case: &str, b: &Build, reference: &Simulation, samples: usize) {
    let start = || {
        let mut sim = b.sim();
        match HybridTickGraph::compile(&sim, MAX_JIT) {
            Ok(mut h) => {
                for &l in &b.levers {
                    h.use_block(&mut sim, l);
                }
                Some((sim, h))
            }
            Err(e) => {
                println!("{case:<24} hybrid       not compiled: {e}");
                None
            }
        }
    };
    let Some((mut sim, mut h)) = start() else {
        return;
    };
    let mut ran = 0;
    while ran < PARITY_TICKS {
        // Uneven slices, so parity covers resuming mid-stream.
        let slice = (ran % 7 + 1).min(PARITY_TICKS - ran);
        match h.run_sim(&mut sim, slice, false) {
            HybridStepOutcome::Bailed(t) => panic!("{case}: hybrid bailed after {}", ran + t),
            _ => ran += slice,
        }
    }
    h.sync_to_sim(&mut sim);
    let d = diffs(reference, &sim, true);
    let st = h.stats();
    let note = format!(
        "static={} dyn={} in={} out={}",
        st.static_nodes, st.dyn_cells, st.dyn_in_ports, st.static_out_ports
    );

    let (mut sim, mut h) = start().expect("compiled once already");
    h.run_sim(&mut sim, 64, false);
    let n = 5_000;
    let ns = best_ns(samples, || {
        let t = Instant::now();
        h.run_sim(&mut sim, n, false);
        t.elapsed().as_nanos()
    });
    report(case, "hybrid", n, ns, d, &note);

    let ns = best_ns(samples, || {
        let t = Instant::now();
        for _ in 0..n / 10 {
            h.run_sim(&mut sim, 10, false);
            h.sync_to_sim(&mut sim);
        }
        t.elapsed().as_nanos()
    });
    report(case, "hybrid+sync", n, ns, 0, "flush every 10 ticks");
}

/// Random ticks over a box of stone with a live circuit in it; `ice` adds the
/// one modelled block that reacts to them.
fn bench_random(side: i32, ice: bool, samples: usize) {
    let mut b = clock_lanes(16, 8);
    for x in 0..side {
        for y in 0..side / 2 {
            for z in 0..side {
                let desc = if ice && (x + y + z) % 97 == 0 {
                    "ice"
                } else {
                    "stone"
                };
                b.put(x, y - side / 2 - 2, z, desc);
            }
        }
    }
    let mut sim = b.sim();
    sim.set_random_ticks(3);
    for &l in &b.levers {
        sim.use_block(l);
    }
    sim.run(64);
    let start = sim.checkpoint();
    let n = 400;
    let ns = best_ns(samples, || {
        sim.restore(&start);
        let t = Instant::now();
        sim.run(n);
        t.elapsed().as_nanos()
    });
    let case = format!("random_{side}{}", if ice { "_ice" } else { "" });
    report(
        &case,
        "sim.run",
        n,
        ns,
        0,
        &format!("cells={}", sim.world().states_slice().len()),
    );
}

/// Per-tick changed-cell extraction, the way a host streams a running build.
fn bench_delta(samples: usize) {
    let mut b = clock_lanes(48, 16);
    b.put(0, 120, 250, "stone");
    let mut sim = b.sim();
    for &l in &b.levers {
        sim.use_block(l);
    }
    sim.run(64);
    sim.world_mut().enable_dirty_tracking();
    let mut shadow = sim.world().states_slice().to_vec();
    let mut pages = Vec::new();
    let mut changed = 0usize;
    let n = 1_000u64;
    let (mut best_total, mut best_drain) = (u128::MAX, u128::MAX);
    for _ in 0..samples {
        let mut drain = 0;
        let t = Instant::now();
        for _ in 0..n {
            sim.run(1);
            let d = Instant::now();
            pages.clear();
            sim.drain_dirty_pages(|p| pages.push(p));
            let states = sim.world().states_slice();
            for &p in &pages {
                let end = ((p + 1) * 256).min(states.len());
                for i in p * 256..end {
                    if shadow[i] != states[i] {
                        shadow[i] = states[i];
                        changed += 1;
                    }
                }
            }
            drain += d.elapsed().as_nanos();
        }
        best_total = best_total.min(t.elapsed().as_nanos());
        best_drain = best_drain.min(drain);
    }
    assert!(
        shadow == sim.world().states_slice(),
        "delta stream lost a change"
    );
    let note = format!("cells={} changed={changed}", shadow.len());
    report(
        "delta_extract",
        "run(1)+drain",
        n,
        best_total as f64,
        0,
        &note,
    );
    report("delta_extract", "drain only", n, best_drain as f64, 0, "");
}

fn main() {
    let filter = std::env::args().nth(1).unwrap_or_default();
    let samples = std::env::args()
        .nth(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(7);
    let want = |case: &str| case.contains(&filter);
    if want("clock_small") {
        bench_logic("clock_small", &clock_lanes(4, 12), samples, true);
    }
    if want("small_lamp") {
        bench_logic("small_lamp", &small(false), samples, true);
    }
    if want("small_piston") {
        bench_logic("small_piston", &small(true), samples, false);
    }
    if want("clock_wide") {
        bench_logic("clock_wide", &clock_lanes(64, 24), samples, true);
    }
    if want("hybrid_pistons") {
        bench_logic("hybrid_pistons", &hybrid_pistons(48, 24, 4), samples, false);
    }
    if want("hybrid_wide_seam") {
        bench_logic("hybrid_wide_seam", &hybrid_wide_seam(48), samples, false);
    }
    if want("random") {
        bench_random(64, false, samples);
        bench_random(64, true, samples);
    }
    if want("delta") {
        bench_delta(samples);
    }
}
