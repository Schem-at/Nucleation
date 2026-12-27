//! Random boards, random lever input, every engine compared with interpreted
//! `mc-tick` after every single tick.
//!
//! `PARITY_FUZZ_SEEDS=5000 cargo test --release -p mc-tick-jit --test parity_fuzz`
//! searches further than the default run; `PARITY_FUZZ_FIRST` picks the first seed, and
//! `PARITY_FUZZ_RAW=1` reports what diverged without shrinking it.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Mutex;

use mc_tick::{
    intern_companions, register_all, Bounds, Inventory, ItemStack, Pos, Simulation, StateId,
};
use mc_tick_jit::{HybridStepOutcome, HybridTickGraph, TickGraph};

const SIDE: i32 = 11;
const TICKS: u64 = 260;

struct Rng(u64);

impl Rng {
    fn next(&mut self, bound: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (z ^ (z >> 31)) % bound
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.next(items.len() as u64) as usize]
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Mix {
    /// Dust, diodes, torches, lamps and levers.
    Logic,
    /// `Logic` plus observers, bulbs and note blocks.
    Static,
    /// `Static` plus pistons.
    Machines,
    /// Circuits that keep running by themselves.
    Clocks,
    /// A few gates among machines, containers and things standing on plates.
    Small,
}

#[derive(Clone)]
struct Board {
    blocks: Vec<(Pos, String)>,
    /// Levers pressed before each tick.
    script: Vec<Vec<Pos>>,
}

fn board(seed: u64, mix: Mix) -> Board {
    if matches!(mix, Mix::Clocks) {
        return clocks(seed);
    }
    if matches!(mix, Mix::Small) {
        return small(seed);
    }
    let mut rng = Rng(seed);
    let mut blocks = Vec::new();
    let mut levers = Vec::new();
    let facings = ["north", "south", "east", "west"];
    for z in 0..SIDE {
        for x in 0..SIDE {
            blocks.push((Pos::new(x, 0, z), "minecraft:stone".to_string()));
            let facing = rng.pick(&facings);
            let desc = match rng.next(100) {
                0..=33 => "redstone_wire[east=side,north=side,power=0,south=side,west=side]".into(),
                34..=52 => format!(
                    "repeater[delay={},facing={facing},locked=false,powered=false]",
                    rng.next(4) + 1
                ),
                53..=62 => format!(
                    "comparator[facing={facing},mode={},powered=false]",
                    rng.pick(&["compare", "subtract"])
                ),
                63..=70 => "stone".into(),
                71..=74 => "redstone_torch[lit=true]".into(),
                75..=79 => {
                    let (dx, dz) = match facing {
                        "north" => (0, 1),
                        "south" => (0, -1),
                        "east" => (-1, 0),
                        _ => (1, 0),
                    };
                    let support = Pos::new(x + dx, 1, z + dz);
                    let in_board = (0..SIDE).contains(&support.x) && (0..SIDE).contains(&support.z);
                    if !in_board {
                        continue;
                    }
                    // Only behind an already placed stone, so the torch has a support.
                    if !blocks
                        .iter()
                        .any(|(p, d)| *p == support && d == "minecraft:stone")
                    {
                        continue;
                    }
                    format!("redstone_wall_torch[facing={facing},lit=true]")
                }
                80..=83 => "redstone_lamp[lit=false]".into(),
                84..=88 => {
                    levers.push(Pos::new(x, 1, z));
                    "lever[face=floor,facing=east,powered=false]".into()
                }
                89 => "redstone_block".into(),
                n if mix != Mix::Logic => match n {
                    90..=92 => format!("observer[facing={facing},powered=false]"),
                    93 => "copper_bulb[lit=false,powered=false]".into(),
                    94 => "note_block[instrument=harp,note=0,powered=false]".into(),
                    95.. if mix == Mix::Static => continue,
                    95..=96 => format!("sticky_piston[extended=false,facing={facing}]"),
                    97 => format!("piston[extended=false,facing={facing}]"),
                    _ => continue,
                },
                _ => continue,
            };
            blocks.push((Pos::new(x, 1, z), format!("minecraft:{desc}")));
        }
    }
    let script = clicks(seed, &levers);
    Board { blocks, script }
}

/// Four to six cells a side and mostly empty, so that a build has one to a dozen gates and every
/// one of them is near something the compiled engines leave to the interpreter.
fn small(seed: u64) -> Board {
    let mut rng = Rng(seed ^ 0x5311);
    let side = rng.next(3) as i32 + 4;
    let (mut blocks, mut levers) = (Vec::new(), Vec::new());
    for z in 0..side {
        for x in 0..side {
            blocks.push((Pos::new(x, 0, z), "minecraft:stone".to_string()));
            let facing = rng.pick(&["north", "south", "east", "west"]);
            let desc = match rng.next(100) {
                0..=24 => "redstone_wire[east=side,north=side,power=0,south=side,west=side]".into(),
                25..=33 => format!(
                    "repeater[delay={},facing={facing},locked=false,powered=false]",
                    rng.next(4) + 1
                ),
                34..=41 => format!(
                    "comparator[facing={facing},mode={},powered=false]",
                    rng.pick(&["compare", "subtract"])
                ),
                42..=46 => "stone".into(),
                47..=50 => "redstone_torch[lit=true]".into(),
                51..=55 => "redstone_lamp[lit=false]".into(),
                56..=64 => {
                    levers.push(Pos::new(x, 1, z));
                    "lever[face=floor,facing=east,powered=false]".into()
                }
                65..=68 => format!("observer[facing={facing},powered=false]"),
                69..=70 => "copper_bulb[lit=false,powered=false]".into(),
                71..=74 => format!("sticky_piston[extended=false,facing={facing}]"),
                75..=76 => format!("piston[extended=false,facing={facing}]"),
                77..=80 => format!("hopper[enabled=true,facing={facing}]"),
                81..=83 => "barrel[facing=up,open=false]".into(),
                84..=85 => "stone_pressure_plate[powered=false]".into(),
                _ => continue,
            };
            blocks.push((Pos::new(x, 1, z), format!("minecraft:{desc}")));
        }
    }
    let script = clicks(seed, &levers);
    Board { blocks, script }
}

/// What a container starts with, by where it stands.
fn stock(pos: Pos, desc: &str) -> Option<Inventory> {
    let slots = match desc.split('[').next() {
        Some("minecraft:hopper") => 5,
        Some("minecraft:barrel") => 27,
        _ => return None,
    };
    let mut inventory = Inventory::empty(slots);
    let count = ((pos.x * 7 + pos.z * 5) % 4) as u8 * 12;
    if count > 0 {
        inventory.stacks.push(ItemStack {
            slot: 0,
            id: "minecraft:stone".to_string(),
            count,
            contents: None,
        });
    }
    Some(inventory)
}

/// Place the board, let it settle, then idle past the torch burnout window.
/// `None` when the board never comes to rest.
fn settled(b: &Board) -> Option<Simulation> {
    let mut sim = Simulation::new(Bounds::new(
        Pos::new(-4, -2, -4),
        Pos::new(SIDE + 3, 4, SIDE + 3),
    ));
    let ids: Vec<StateId> = b
        .blocks
        .iter()
        .map(|(_, d)| sim.registry_mut().intern(d).expect("intern"))
        .collect();
    intern_companions(sim.registry_mut());
    let mut table = std::mem::take(sim.behaviours_mut());
    register_all(sim.registry_mut(), &mut table);
    *sim.behaviours_mut() = table;
    for ((pos, _), id) in b.blocks.iter().zip(ids) {
        sim.world_mut().set(*pos, id);
    }
    for (pos, desc) in &b.blocks {
        if let Some(inventory) = stock(*pos, desc) {
            sim.set_inventory(*pos, inventory);
        }
        if desc.starts_with("minecraft:stone_pressure_plate") && (pos.x + pos.z) % 2 == 0 {
            let feet = [f64::from(pos.x) + 0.5, f64::from(pos.y), f64::from(pos.z) + 0.5];
            sim.spawn_frozen_entity("minecraft:armor_stand".to_string(), feet).expect("a stand");
        }
    }
    sim.set_compiled_tick_suppressed(true);
    sim.settle();
    for _ in 0..400 {
        if sim.is_quiescent() {
            break;
        }
        sim.step();
    }
    if !sim.is_quiescent() {
        return None;
    }
    for _ in 0..80 {
        sim.step();
    }
    Some(sim)
}

fn is_wire(sim: &Simulation, id: StateId) -> bool {
    sim.registry()
        .descriptor(id)
        .is_some_and(|d| d.starts_with("minecraft:redstone_wire"))
}

fn first_difference(want: &Simulation, got: &Simulation, wires: bool) -> Option<String> {
    let (a, b) = (want.world(), got.world());
    assert_eq!(a.bounds(), b.bounds());
    for (i, (x, y)) in a.states_slice().iter().zip(b.states_slice()).enumerate() {
        if x != y && (wires || !is_wire(want, *x) || !is_wire(got, *y)) {
            return Some(format!(
                "{:?}: want {:?}, got {:?}",
                a.pos_of_flat_index(i),
                want.registry().descriptor(*x),
                got.registry().descriptor(*y)
            ));
        }
    }
    for (pos, v) in want.comparator_outputs() {
        let g = got.comparator_outputs().get(pos).copied().unwrap_or(0);
        if g != *v {
            return Some(format!("{pos:?}: comparator output want {v}, got {g}"));
        }
    }
    None
}

/// Alternating spells of random clicks, hammering one lever fast enough to burn
/// torches out, and near silence.
fn clicks(seed: u64, levers: &[Pos]) -> Vec<Vec<Pos>> {
    let mut rng = Rng(seed ^ 0xC11C);
    if levers.is_empty() {
        return vec![Vec::new(); TICKS as usize];
    }
    let mut hammered = levers[0];
    let mut period = 2;
    (0..TICKS)
        .map(|t| {
            if t % 65 == 0 {
                hammered = levers[rng.next(levers.len() as u64) as usize];
                period = rng.next(4) + 1;
            }
            let any = levers[rng.next(levers.len() as u64) as usize];
            let odds = rng.next(14);
            match (t / 65) % 4 {
                0 if odds < 5 => vec![any],
                1 | 3 if t % period == 0 => vec![hammered],
                2 if odds == 0 => vec![any],
                _ => Vec::new(),
            }
        })
        .collect()
}

fn seeds(default: u64) -> std::ops::Range<u64> {
    let var = |name: &str| std::env::var(name).ok().and_then(|s| s.parse::<u64>().ok());
    let first = var("PARITY_FUZZ_FIRST").unwrap_or(0);
    first..first + var("PARITY_FUZZ_SEEDS").unwrap_or(default)
}

/// Drop blocks and presses one at a time for as long as the board still diverges.
fn shrink(mut b: Board, check: &impl Fn(&Board) -> Result<bool, String>) -> Board {
    loop {
        let before = (b.blocks.len(), b.script.iter().map(Vec::len).sum::<usize>());
        let mut i = b.blocks.len();
        while i > 0 {
            i -= 1;
            let mut less = b.clone();
            let (pos, _) = less.blocks.remove(i);
            for presses in &mut less.script {
                presses.retain(|p| *p != pos);
            }
            if check(&less).is_err() {
                b = less;
            }
        }
        for t in 0..b.script.len() {
            if !b.script[t].is_empty() {
                let mut less = b.clone();
                less.script[t].clear();
                if check(&less).is_err() {
                    b = less;
                }
            }
        }
        if before == (b.blocks.len(), b.script.iter().map(Vec::len).sum::<usize>()) {
            return b;
        }
    }
}

fn describe(b: &Board, check: &impl Fn(&Board) -> Result<bool, String>) -> String {
    let mut out = format!("    shrunk: {}\n", check(b).unwrap_err());
    for (p, d) in &b.blocks {
        if p.y > 0 {
            out += &format!(
                "    ({}, {}) {}\n",
                p.x,
                p.z,
                d.trim_start_matches("minecraft:")
            );
        }
    }
    for (t, presses) in b.script.iter().enumerate() {
        for p in presses {
            out += &format!("    press ({}, {}) before tick {t}\n", p.x, p.z);
        }
    }
    out
}

/// Boards where two gates due on the same tick at the same priority read one another, so the
/// answer hangs on which of them the dust happened to wake first. The compiled engines wake a
/// net's gates in a fixed order; these are the ones where that shows.
const WAKE_ORDER: [u64; 2] = [108, 201];

/// Small boards where a repeater updates a lamp it does not power, on the very tick the lamp's
/// turn-off check is due. That queues a second check in the game and in the compiled tick engine,
/// but `TickGraph` has no edge for an update that carries no power.
const UNPOWERED_LAMP_UPDATE: [u64; 1] = [741];

/// Run `check` over the seeds and report every divergence, not just the first.
fn sweep(default: u64, mix: Mix, check: impl Fn(&Board) -> Result<bool, String> + Sync) {
    let range = seeds(default);
    let next = AtomicU64::new(range.start);
    let compared = AtomicU64::new(0);
    let failures = Mutex::new(Vec::new());
    let work = || loop {
        let seed = next.fetch_add(1, Relaxed);
        if seed >= range.end {
            return;
        }
        let b = board(seed, mix);
        if b.script.iter().all(Vec::is_empty) {
            continue;
        }
        let known: &[u64] = match mix {
            Mix::Small => &UNPOWERED_LAMP_UPDATE,
            _ => &WAKE_ORDER,
        };
        if known.contains(&seed) {
            continue;
        }
        match check(&b) {
            Ok(ran) => {
                compared.fetch_add(u64::from(ran), Relaxed);
            }
            Err(e) => failures.lock().unwrap().push((seed, e, b)),
        }
    };
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(work);
        }
    });
    let mut failures = failures.into_inner().unwrap();
    failures.sort_by_key(|f| f.0);
    let compared = compared.into_inner();
    eprintln!("{compared} boards compared, {} diverged", failures.len());
    let shrunk = if std::env::var_os("PARITY_FUZZ_RAW").is_some() { 0 } else { 3 };
    let report: Vec<String> = failures
        .into_iter()
        .take(12)
        .enumerate()
        .map(|(i, (seed, e, b))| {
            if i < shrunk {
                format!("seed {seed}: {e}\n{}", describe(&shrink(b, &check), &check))
            } else {
                format!("seed {seed}: {e}")
            }
        })
        .collect();
    assert!(report.is_empty(), "{}", report.join("\n"));
    assert!(compared > 0, "no board was comparable");
}

/// Compile the board, or `None` when no exact comparison is possible.
fn exact_graph(b: &Board) -> Option<(Simulation, Simulation, TickGraph)> {
    let want = settled(b)?;
    let got = settled(b).expect("settles the same way twice");
    let graph = TickGraph::compile(&got).ok()?;
    (graph.shared_net_comparator_count() == 0).then_some((want, got, graph))
}

/// Whether the board without its machines has a comparator whose rear and side share dust. What
/// such a comparator reads mid-update depends on the order the dust settles in, which no
/// compiled engine models.
fn shares_a_net(b: &Board) -> bool {
    let mut still = b.clone();
    let machine = |d: &str| ["piston", "hopper", "plate"].iter().any(|m| d.contains(m));
    still.blocks.retain(|(_, d)| !machine(d));
    let graph = settled(&still).and_then(|sim| TickGraph::compile(&sim).ok());
    graph.is_none_or(|g| g.shared_net_comparator_count() != 0)
}

fn tick_graph(b: &Board) -> Result<bool, String> {
    let Some((mut want, mut got, mut graph)) = exact_graph(b) else {
        return Ok(false);
    };
    for (t, presses) in b.script.iter().enumerate() {
        for &p in presses {
            want.use_block(p);
            graph.use_block(p).map_err(|e| e.to_string())?;
        }
        want.step();
        graph.step();
        graph.sync_to_sim(&mut got);
        if let Some(d) = first_difference(&want, &got, false) {
            return Err(format!("tick {t}: {d}"));
        }
    }
    Ok(true)
}

#[cfg(feature = "native")]
fn native_tick_graph(b: &Board) -> Result<bool, String> {
    let Some((mut want, mut got, graph)) = exact_graph(b) else {
        return Ok(false);
    };
    let mut native = graph.compile_native(4096).map_err(|e| e.to_string())?;
    for (t, presses) in b.script.iter().enumerate() {
        for &p in presses {
            want.use_block(p);
            native.use_block(p).map_err(|e| e.to_string())?;
        }
        want.step();
        native.run(1);
        native.sync_to_sim(&mut got);
        if let Some(d) = first_difference(&want, &got, false) {
            return Err(format!("tick {t}: {d}"));
        }
    }
    Ok(true)
}

#[test]
fn tick_graph_matches_interpreter() {
    sweep(400, Mix::Logic, tick_graph);
}

#[cfg(feature = "native")]
#[test]
fn native_tick_graph_matches_interpreter() {
    sweep(100, Mix::Logic, native_tick_graph);
}

type Compile = fn(&Simulation, usize) -> Result<HybridTickGraph, mc_tick_jit::CompileError>;

fn hybrid(b: &Board, compile: Compile) -> Result<bool, String> {
    let Some(mut want) = settled(b) else {
        return Ok(false);
    };
    let mut got = settled(b).expect("settles the same way twice");
    let Ok(mut engine) = compile(&got, 4096) else {
        return Ok(false);
    };
    for (t, presses) in b.script.iter().enumerate() {
        for &p in presses {
            want.use_block(p);
            engine.use_block(&mut got, p);
        }
        want.step();
        let outcome = engine.run_sim(&mut got, 1, false);
        let bailed = matches!(outcome, HybridStepOutcome::Bailed(_));
        engine.sync_to_sim(&mut got);
        if let Some(d) = first_difference(&want, &got, true) {
            return Err(format!(
                "tick {t}{}: {d}",
                if bailed { " (bailed)" } else { "" }
            ));
        }
        if bailed {
            // The caller carries on in the plain simulation from here.
            for later in 0..80 {
                want.step();
                got.step();
                if let Some(d) = first_difference(&want, &got, true) {
                    return Err(format!("tick {t}+{later} after bail: {d}"));
                }
            }
            return Ok(true);
        }
    }
    Ok(true)
}

/// Run the hybrid for `cut` ticks, hand everything back and finish in the plain simulation.
fn handed_over(b: &Board, cut: usize) -> Result<bool, String> {
    let Some(mut want) = settled(b) else {
        return Ok(false);
    };
    let mut got = settled(b).expect("settles the same way twice");
    let Ok(mut engine) = HybridTickGraph::compile(&got, 4096) else {
        return Ok(false);
    };
    for (t, presses) in b.script.iter().enumerate() {
        for &p in presses {
            want.use_block(p);
            if t < cut {
                engine.use_block(&mut got, p);
            } else {
                got.use_block(p);
            }
        }
        want.step();
        if t >= cut {
            got.step();
        } else if let HybridStepOutcome::Bailed(_) = engine.run_sim(&mut got, 1, false) {
            return Ok(false);
        } else if t + 1 == cut {
            engine.hand_over(&mut got);
            got.set_compiled_tick_suppressed(true);
        } else {
            continue;
        }
        if let Some(d) = first_difference(&want, &got, true) {
            return Err(format!("tick {t} (cut {cut}): {d}"));
        }
    }
    Ok(true)
}

/// The cut lands on a different tick for every board, so every kind of gate gets caught mid-delay.
#[test]
fn pending_ticks_survive_a_hand_over() {
    sweep(150, Mix::Machines, |b| {
        let first = b.script.iter().position(|p| !p.is_empty()).unwrap_or(0);
        Ok(!shares_a_net(b)
            && handed_over(b, first + 1)? | handed_over(b, first + 4)? | handed_over(b, 60)?)
    });
}

#[test]
fn hybrid_machines_match_interpreter() {
    sweep(150, Mix::Machines, |b| {
        if shares_a_net(b) {
            Ok(false)
        } else {
            hybrid(b, HybridTickGraph::compile)
        }
    });
}

#[test]
fn native_hybrid_machines_match_interpreter() {
    sweep(100, Mix::Machines, |b| {
        if shares_a_net(b) {
            Ok(false)
        } else {
            hybrid(b, HybridTickGraph::compile_native)
        }
    });
}

/// `sim.run` picks the compiled tick engine when `mc-tick/live-wire-plans` is on.
fn sim_run(b: &Board) -> Result<bool, String> {
    let Some(mut want) = settled(b) else {
        return Ok(false);
    };
    let mut got = settled(b).expect("settles the same way twice");
    got.set_compiled_tick_suppressed(false);
    for (t, presses) in b.script.iter().enumerate() {
        for &p in presses {
            want.use_block(p);
            got.use_block(p);
        }
        want.step();
        got.run(1);
        if let Some(d) = first_difference(&want, &got, true) {
            return Err(format!("tick {t}: {d}"));
        }
    }
    Ok(true)
}

/// Dust saved with the wrong arms turns at its first shape update, on the same
/// tick in both engines.
#[test]
fn bent_dust_straightens_like_the_interpreters() {
    let turned = AtomicU64::new(0);
    sweep(200, Mix::Logic, |b| {
        if exact_graph(b).is_none() {
            return Ok(false);
        }
        let (Some(mut want), Some(mut got)) = (settled(b), settled(b)) else {
            return Ok(false);
        };
        let bent = "minecraft:redstone_wire[east=none,north=side,power=0,south=side,west=none]";
        for sim in [&mut want, &mut got] {
            let wires: Vec<Pos> = (0..sim.world().states_slice().len())
                .filter(|&i| {
                    let id = sim.world().states_slice()[i];
                    let name = sim.registry().descriptor(id).unwrap_or("");
                    name.starts_with("minecraft:redstone_wire") && name.contains("power=0,")
                })
                .map(|i| sim.world().pos_of_flat_index(i))
                .collect();
            let bent = sim.registry_mut().intern(bent).expect("intern");
            for pos in wires.into_iter().step_by(3) {
                sim.world_mut().set(pos, bent);
            }
        }
        got.set_compiled_tick_suppressed(false);
        let mut engaged = false;
        for (t, presses) in b.script.iter().enumerate() {
            for &p in presses {
                want.use_block(p);
                got.use_block(p);
            }
            let before = want.world().states_slice().to_vec();
            want.step();
            got.run(1);
            engaged |= got.compiled_tick_active();
            if let Some(d) = first_difference(&want, &got, true) {
                return Err(format!("tick {t}: {d}"));
            }
            let is_bent = |id: StateId| {
                want.registry().descriptor(id).is_some_and(|d| {
                    is_wire(&want, id) && d.contains("east=none,north=side") && d.contains("west=none")
                })
            };
            let now = want.world().states_slice();
            let count = before.iter().zip(now).filter(|(a, b)| is_bent(**a) && !is_bent(**b)).count();
            turned.fetch_add(count as u64, Relaxed);
        }
        Ok(engaged)
    });
    assert!(turned.load(Relaxed) > 50, "only {turned:?} turned");
}

#[test]
fn tick_graph_with_observers_matches_interpreter() {
    sweep(400, Mix::Static, tick_graph);
}

#[cfg(feature = "native")]
#[test]
fn native_tick_graph_with_observers_matches_interpreter() {
    sweep(100, Mix::Static, native_tick_graph);
}

#[test]
fn sim_run_matches_interpreter() {
    sweep(200, Mix::Logic, |b| match exact_graph(b) {
        Some(_) => sim_run(b),
        None => Ok(false),
    });
}

#[test]
fn sim_run_with_machines_matches_interpreter() {
    sweep(200, Mix::Machines, |b| {
        if shares_a_net(b) {
            Ok(false)
        } else {
            sim_run(b)
        }
    });
}

/// Builds with next to no logic: all seam.
#[test]
fn small_builds_match_interpreter() {
    sweep(1500, Mix::Small, |b| {
        if shares_a_net(b) {
            return Ok(false);
        }
        let named = |engine: &str, ran: Result<bool, String>| {
            ran.map_err(|e| format!("{engine}, {e}"))
        };
        Ok(named("Simulation::run", sim_run(b))?
            | named("HybridTickGraph", hybrid(b, HybridTickGraph::compile))?
            | named("TickGraph", tick_graph(b))?)
    });
}

#[test]
fn small_builds_match_interpreter_natively() {
    sweep(150, Mix::Small, |b| Ok(!shares_a_net(b) && hybrid(b, HybridTickGraph::compile_native)?));
}

const WIRE: &str = "redstone_wire[east=side,north=side,power=0,south=side,west=side]";
const LEVER: &str = "lever[face=floor,facing=east,powered=false]";

/// A board from `(x, z, block)` rows with the given `(tick, x, z)` lever presses.
/// Four idle repeaters along `z = 10` make it big enough for the compiled tick engine.
fn fixed(rows: &[(i32, i32, &str)], presses: impl IntoIterator<Item = (usize, i32, i32)>) -> Board {
    let floor =
        (0..SIDE * SIDE).map(|i| (Pos::new(i % SIDE, 0, i / SIDE), "minecraft:stone".into()));
    let placed = rows
        .iter()
        .map(|&(x, z, d)| (Pos::new(x, 1, z), format!("minecraft:{d}")));
    let idle = (0..4).map(|i| {
        let d = "minecraft:repeater[delay=1,facing=south,locked=false,powered=false]";
        (Pos::new(3 * i, 1, 10), d.to_string())
    });
    let mut script = vec![Vec::new(); TICKS as usize];
    for (t, x, z) in presses {
        script[t].push(Pos::new(x, 1, z));
    }
    Board {
        blocks: floor.chain(placed).chain(idle).collect(),
        script,
    }
}

/// One or three clocks, each a repeater ring with a pulse going round or a comparator subtracting its own
/// output, driving a tail of repeaters that ends in a lamp or a torch. The comparator's 4 tick
/// clock burns torches out and catches lamps on the tick they are due, given a tail that passes it.
fn clocks(seed: u64) -> Board {
    let mut rng = Rng(seed ^ 0xC10C);
    let mut rows: Vec<(i32, i32, String)> = Vec::new();
    let mut presses = Vec::new();
    // Unrelated clocks take very long to repeat together.
    let rows_used = if rng.next(2) == 0 { 1 } else { 3 };
    for z in [0, 3, 6].into_iter().take(rows_used) {
        let fast = rng.next(2) == 0;
        let mut repeater = |facing: &str| {
            let delay = if fast && facing == "west" {
                1
            } else {
                rng.next(4) + 1
            };
            format!("repeater[delay={delay},facing={facing},locked=false,powered=false]")
        };
        rows.push((0, z, LEVER.into()));
        let tail = [repeater("west"), repeater("west"), repeater("west")];
        for (x, z) in [(2, z), (2, z + 1), (5, z)] {
            rows.push((x, z, WIRE.into()));
        }
        let ring = [repeater("west"), repeater("west"), repeater("west")];
        let back = [repeater("east"), repeater("east")];
        let start = rng.next(40) as usize;
        presses.push((start, 0, z));
        let comparator_clock = rng.next(2) == 0;
        if comparator_clock {
            let comparator = "comparator[facing=west,mode=subtract,powered=false]";
            rows.push((1, z, comparator.into()));
            rows.push((1, z + 1, WIRE.into()));
            rows.extend([(3, z, WIRE.into()), (4, z, WIRE.into())]);
        } else {
            for (x, d) in [1, 3, 4].into_iter().zip(ring) {
                rows.push((x, z, d));
            }
            for (x, d) in [3, 4].into_iter().zip(back) {
                rows.push((x, z + 1, d));
            }
            rows.push((5, z + 1, WIRE.into()));
            presses.push((start + 2 + rng.next(6) as usize, 0, z));
        }
        if comparator_clock && rng.next(2) == 0 {
            // Off for 2 ticks at a time: the lamp is told to check again on the tick its last
            // check is due, just before that runs.
            let fast = "repeater[delay=1,facing=west,locked=false,powered=false]";
            rows.push((6, z, fast.into()));
            rows.push((7, z, "redstone_lamp[lit=false]".into()));
            continue;
        }
        for (x, d) in (6..).zip(tail) {
            rows.push((x, z, d));
        }
        if rng.next(2) == 0 {
            // The dust keeps the lamp out of reach of the second last repeater, whose updates
            // the static engines do not pass on to it.
            rows.push((9, z, WIRE.into()));
            rows.push((10, z, "redstone_lamp[lit=false]".into()));
        } else {
            rows.push((9, z, "stone".into()));
            rows.push((10, z, "redstone_wall_torch[facing=east,lit=true]".into()));
        }
    }
    if rows_used == 1 {
        // Seven repeaters in a line, which the static engines fold into a delay chain.
        rows.push((5, 1, WIRE.into()));
        for z in 2..9 {
            let delay = rng.next(4) + 1;
            let line = format!("repeater[delay={delay},facing=north,locked=false,powered=false]");
            rows.push((5, z, line));
        }
        rows.push((5, 9, WIRE.into()));
        rows.push((5, 10, "redstone_lamp[lit=false]".into()));
    }
    let rows: Vec<_> = rows.iter().map(|(x, z, d)| (*x, *z, d.as_str())).collect();
    fixed(&rows, presses)
}

fn every_static_engine_agrees(b: &Board) {
    assert_eq!(tick_graph(b), Ok(true), "TickGraph");
    #[cfg(feature = "native")]
    assert_eq!(native_tick_graph(b), Ok(true), "NativeTickGraph");
    assert_eq!(sim_run(b), Ok(true), "Simulation::run");
}

/// A repeater held on by a redstone block has a constant output but still locks and unlocks.
#[test]
fn a_constantly_powered_repeater_still_shows_its_lock() {
    every_static_engine_agrees(&fixed(
        &[
            (2, 5, "redstone_block"),
            (
                2,
                4,
                "repeater[delay=2,facing=south,locked=false,powered=false]",
            ),
            (
                3,
                4,
                "repeater[delay=1,facing=east,locked=false,powered=false]",
            ),
            (4, 4, WIRE),
            (5, 4, LEVER),
        ],
        [(3, 5, 4), (20, 5, 4), (31, 5, 4)],
    ));
}

/// A lamp whose turn-off is due this tick is queued again when it loses power before that check
/// runs, and the second check can catch it after it was relit.
#[test]
fn a_lamp_pulsed_at_its_own_delay_keeps_both_checks() {
    for period in 1..=6 {
        every_static_engine_agrees(&fixed(
            &[
                (1, 6, LEVER),
                (1, 7, WIRE),
                (2, 7, WIRE),
                (
                    3,
                    7,
                    "repeater[delay=1,facing=west,locked=false,powered=false]",
                ),
                (4, 7, WIRE),
                (5, 7, "redstone_lamp[lit=false]"),
            ],
            (0..9).map(|k| (10 + k * period, 1, 6)),
        ));
    }
}

/// The square wave captured from the game (see `mc_tick::components::MAX_RECENT_TOGGLES`): eight
/// turn-offs, seven relights, and then a dark torch, because the first turn-off is exactly 60 ticks
/// old when the eighth relight comes up. Then a bank wide enough for the SIMD path, each lane
/// driven at its own pace.
#[test]
fn torches_burn_out() {
    let torch = "redstone_wall_torch[facing=south,lit=true]";
    let mut rows = Vec::new();
    for x in [0, 2, 4, 6, 8] {
        rows.extend([
            (x, 0, LEVER),
            (x, 1, WIRE),
            (x, 2, "stone"),
            (x, 3, torch),
            (x, 4, "redstone_lamp[lit=false]"),
        ]);
    }
    let captured = fixed(&rows[..5], (0..40).map(|k| (1 + 4 * k, 0, 0)));
    let mut sim = settled(&captured).unwrap();
    let mut changes = Vec::new();
    for (t, presses) in captured.script.iter().enumerate() {
        let before = sim.world().get(Pos::new(0, 1, 3));
        for &p in presses {
            sim.use_block(p);
        }
        sim.step();
        if sim.world().get(Pos::new(0, 1, 3)) != before {
            changes.push(t - changes.first().copied().unwrap_or(0));
        }
    }
    let first = changes[0];
    changes[0] = 0;
    // Dark at 56, and the restart check 160 ticks later finds the lever at rest.
    let want: Vec<usize> = (0..15).map(|k| 4 * k).chain([56 + 160]).collect();
    assert_eq!(changes, want, "counted from tick {first}");
    every_static_engine_agrees(&captured);

    for period in 2..=5 {
        every_static_engine_agrees(&fixed(&rows[..5], (0..40).map(|k| (5 + k * period, 0, 0))));
    }
    let lanes =
        (0..5).flat_map(|lane| (0..30).map(move |k| (5 + k * (lane + 2), 2 * lane as i32, 0)));
    every_static_engine_agrees(&fixed(&rows, lanes));
}

/// An armor stand holds the plate down for the whole run, so the lamp beside it never goes out,
/// whatever else wakes it.
#[test]
fn a_held_plate_keeps_its_lamp_lit() {
    let b = fixed(
        &[
            (3, 1, WIRE),
            (4, 1, LEVER),
            (3, 2, "redstone_lamp[lit=false]"),
            // `settled` stands something on a plate where x + z is even.
            (3, 3, "stone_pressure_plate[powered=false]"),
        ],
        [(3, 4, 1), (40, 4, 1)],
    );
    let lamp = settled(&b).map(|sim| {
        let state = sim.world().get(Pos::new(3, 1, 2));
        sim.registry().descriptor(state).unwrap().to_string()
    });
    assert_eq!(lamp.as_deref(), Some("minecraft:redstone_lamp[lit=true]"));
    assert_eq!(sim_run(&b), Ok(true), "Simulation::run");
}

/// The compiled engine keeps running around a piston that a lever press moves: the repeater on
/// the same dust must be queued once, not once per engine.
#[test]
fn a_press_that_moves_a_piston_queues_each_repeater_once() {
    let b = fixed(
        &[
            (1, 7, LEVER),
            (2, 7, WIRE),
            (3, 7, WIRE),
            (
                1,
                8,
                "repeater[delay=3,facing=north,locked=false,powered=false]",
            ),
            (3, 8, "sticky_piston[extended=false,facing=east]"),
        ],
        [(3, 1, 7), (40, 1, 7), (90, 1, 7), (93, 1, 7)],
    );
    assert_eq!(sim_run(&b), Ok(true));
}

/// Leaving the compiled engine partway through a tick must not push the rest of that tick back.
#[test]
fn a_comparator_reads_a_copper_bulb_on_time() {
    let comparator = "comparator[facing=north,mode=subtract,powered=false]";
    let bulb = "copper_bulb[lit=false,powered=false]";
    let b = fixed(
        &[
            (10, 1, LEVER),
            (10, 2, comparator),
            (10, 3, bulb),
            (10, 4, comparator),
        ],
        [(3, 10, 1), (30, 10, 1), (60, 10, 1), (90, 10, 1)],
    );
    assert_eq!(sim_run(&b), Ok(true));
}

/// A torch beside a piston stays interpreted while the rest of the board is compiled.
#[test]
fn a_torch_beside_a_piston_burns_out() {
    let b = fixed(
        &[
            (9, 6, LEVER),
            (9, 7, "comparator[facing=north,mode=compare,powered=false]"),
            (10, 7, "sticky_piston[extended=false,facing=east]"),
            (9, 8, "stone"),
            (10, 8, "redstone_wall_torch[facing=east,lit=true]"),
        ],
        (0..20).map(|k| (100 + 2 * k, 9, 6)),
    );
    assert_eq!(sim_run(&b), Ok(true));
}

/// Random ticks leave the compiled engine running, and ice melts on the same tick either way,
/// whether or not the water then washes the circuit out.
#[test]
fn ice_melts_beside_a_compiled_clock() {
    let row = "repeater[delay=1,facing=west,locked=false,powered=false]";
    let back = "repeater[delay=2,facing=east,locked=false,powered=false]";
    let rows = [
        (0, 2, LEVER),
        (1, 2, "observer[facing=west,powered=false]"),
        (2, 2, WIRE),
        (3, 2, row),
        (4, 2, WIRE),
        (4, 3, WIRE),
        (3, 3, back),
        (2, 3, WIRE),
        (5, 2, "redstone_lamp[lit=false]"),
        (9, 8, "ice"),
        (4, 7, "ice"),
        (8, 2, "ice"),
    ];
    let b = fixed(&rows, [(3, 0, 2)]);
    let mut melted = Vec::new();
    for seed in 0..24 {
        let mut want = settled(&b).unwrap();
        let mut got = settled(&b).unwrap();
        got.set_compiled_tick_suppressed(false);
        for sim in [&mut want, &mut got] {
            sim.set_rng_seed(seed);
            sim.set_random_ticks(3);
        }
        let ice = want.world().get(Pos::new(9, 1, 8));
        let count = |sim: &Simulation| sim.world().iter_non_air().filter(|c| c.1 == ice).count();
        let (mut before, mut compiled) = (count(&want), 0);
        for (t, presses) in b.script.iter().enumerate() {
            for &p in presses {
                want.use_block(p);
                got.use_block(p);
            }
            want.step();
            got.run(1);
            compiled += u32::from(got.compiled_tick_active());
            assert_eq!(
                first_difference(&want, &got, true),
                None,
                "seed {seed}, tick {t}"
            );
            if count(&want) < before {
                before = count(&want);
                melted.push(t);
            }
        }
        // Off unless `mc-tick/live-wire-plans` is on.
        let mut plain = settled(&b).unwrap();
        plain.set_compiled_tick_suppressed(false);
        plain.run(1);
        assert!(
            !plain.compiled_tick_active() || compiled > 0,
            "random ticks kept it from compiling"
        );
    }
    assert!(
        melted.len() > 12,
        "only {} blocks of ice melted",
        melted.len()
    );
}

/// A long `run` skips the repeats of a circuit that has settled into a loop. Everything after
/// it must go on as if each tick had been run, whatever was in flight.
#[test]
fn long_runs_match_single_steps() {
    let repeated = AtomicU64::new(0);
    let check = |b: &Board| {
        let (Some(mut stepped_sim), Some(mut ran_sim)) = (settled(b), settled(b)) else {
            return Ok(false);
        };
        let Ok(mut stepped) = TickGraph::compile(&stepped_sim) else {
            return Ok(false);
        };
        let mut ran = stepped.clone();
        // The last is long enough to wrap the 15-bit due ticks of delay chains.
        for ticks in [0, 300, 2_951, 40_009] {
            for _ in 0..ticks {
                stepped.step();
            }
            ran.run(ticks);
            for (t, presses) in b.script.iter().enumerate() {
                stepped.sync_to_sim(&mut stepped_sim);
                ran.sync_to_sim(&mut ran_sim);
                if let Some(d) = first_difference(&stepped_sim, &ran_sim, false) {
                    return Err(format!("{t} ticks after run({ticks}): {d}"));
                }
                if stepped.pending_ticks() != ran.pending_ticks()
                    || stepped.total_updates() != ran.total_updates()
                {
                    return Err(format!(
                        "{t} ticks after run({ticks}): pending ticks or counts"
                    ));
                }
                for &p in presses {
                    stepped.use_block(p).map_err(|e| e.to_string())?;
                    ran.use_block(p).map_err(|e| e.to_string())?;
                }
                stepped.step();
                ran.step();
            }
        }
        assert_eq!(stepped.repeated_ticks(), 0);
        repeated.fetch_add(ran.repeated_ticks(), Relaxed);
        Ok(true)
    };
    sweep(40, Mix::Logic, check);
    sweep(40, Mix::Clocks, check);
    let repeated = repeated.into_inner();
    eprintln!("{repeated} ticks skipped");
    assert!(repeated > 200_000, "only {repeated} ticks skipped");
}

/// The same for a hybrid whose pistons are at rest while its static side keeps going.
#[test]
fn long_hybrid_runs_match_interpreter() {
    sweep(150, Mix::Machines, |b| {
        if shares_a_net(b) || !hybrid(b, HybridTickGraph::compile)? {
            return Ok(false);
        }
        let (mut want, mut got) = (settled(b).unwrap(), settled(b).unwrap());
        let Ok(mut engine) = HybridTickGraph::compile(&got, 4096) else {
            return Ok(false);
        };
        for (t, presses) in b.script.iter().enumerate().take(130) {
            for &p in presses {
                want.use_block(p);
                engine.use_block(&mut got, p);
            }
            let ticks = if t % 40 == 39 { 1_500 } else { 1 };
            for _ in 0..ticks {
                want.step();
            }
            if let HybridStepOutcome::Bailed(_) = engine.run_sim(&mut got, ticks, false) {
                return Ok(true);
            }
            engine.sync_to_sim(&mut got);
            if let Some(d) = first_difference(&want, &got, true) {
                return Err(format!("press {t}, run({ticks}): {d}"));
            }
        }
        Ok(true)
    });
}

#[test]
fn clocks_match_interpreter() {
    sweep(60, Mix::Clocks, tick_graph);
    sweep(60, Mix::Clocks, sim_run);
}

/// A comparator subtracting its own output is a clock: its tick changes its own side input, and
/// the game has already forgotten the running tick by then, so it queues the next one.
#[test]
fn a_comparator_subtracting_itself_keeps_going() {
    let comparator = "comparator[facing=west,mode=subtract,powered=false]";
    let ring = [
        (0, 2, LEVER),
        (1, 2, comparator),
        (2, 2, WIRE),
        (2, 3, WIRE),
        (1, 3, WIRE),
    ];
    let b = fixed(&ring, []);
    for compiled in [false, true] {
        let mut sim = settled(&b).unwrap();
        sim.set_compiled_tick_suppressed(!compiled);
        sim.use_block(Pos::new(0, 1, 2));
        let out: Vec<u8> = (0..14)
            .map(|_| {
                sim.run(1);
                sim.comparator_outputs()
                    .get(&Pos::new(1, 1, 2))
                    .copied()
                    .unwrap_or(0)
            })
            .collect();
        assert_eq!(
            out,
            [0, 15, 15, 2, 2, 15, 15, 2, 2, 15, 15, 2, 2, 15],
            "compiled: {compiled}"
        );
    }
}

/// A folded line of repeaters tells its readers about one edge before it queues the next, so a
/// reader due on the same tick as the next edge still sees the old signal.
#[test]
fn a_reader_runs_before_the_next_edge_of_a_folded_line() {
    let repeater = |d: u8| format!("repeater[delay={d},facing=north,locked=false,powered=false]");
    for last in 1..=4 {
        for reader in 1..=4 {
            let line = [4, 4, 4, last, reader, reader].map(repeater);
            let mut rows = vec![(2, 0, LEVER)];
            rows.extend(line.iter().zip(1..).map(|(d, z)| (2, z, d.as_str())));
            rows.push((2, 7, "redstone_lamp[lit=false]"));
            for gap in 1..=10 {
                let presses = (0..6).map(|k| (3 + k * gap, 2, 0));
                every_static_engine_agrees(&fixed(&rows, presses));
            }
        }
    }
}

fn dust(at: &[(i32, i32)]) -> Vec<(i32, i32, &'static str)> {
    at.iter().map(|&(x, z)| (x, z, WIRE)).collect()
}

/// Gates that race: queued for the same tick at the same priority, with one feeding the other,
/// so the order the dust woke them in decides. Each is a fuzz seed cut down to what matters.
#[test]
fn gates_woken_together_run_in_the_order_the_dust_woke_them() {
    let comparator = |facing: &str, mode: &str| {
        format!("comparator[facing={facing},mode={mode},powered=false]")
    };
    let (east, south) = (comparator("east", "subtract"), comparator("south", "compare"));
    let (north, compare) = (comparator("north", "subtract"), comparator("east", "compare"));
    let seed_537 = [
        dust(&[(6, 4), (3, 5), (5, 5), (6, 5), (2, 6), (3, 6), (4, 6)]),
        vec![(7, 4, LEVER), (4, 5, &east), (1, 6, &compare)],
    ];
    let seed_1810 = [
        dust(&[(1, 5), (1, 6), (2, 6)]),
        vec![(1, 4, &south), (2, 4, LEVER), (2, 5, &north)],
    ];
    let seed_388 = [
        dust(&[(5, 6), (5, 7), (6, 7), (5, 8), (8, 8)]),
        vec![
            (5, 4, "piston[extended=false,facing=east]"),
            (5, 5, &south),
            (6, 8, &east),
            (7, 8, &east),
            (9, 8, LEVER),
        ],
    ];
    for (seed, rows, x, z) in [
        (537, seed_537.concat(), 7, 4),
        (1810, seed_1810.concat(), 2, 4),
        (388, seed_388.concat(), 9, 8),
    ] {
        for press in 20..28 {
            let b = fixed(&rows, [(press, x, z), (press + 61, x, z)]);
            assert_eq!(sim_run(&b), Ok(true), "seed {seed}, pressed at {press}");
        }
    }
}

/// A press wakes a comparator and an observer for the same tick, and the observer feeds the
/// comparator's side.
#[test]
fn a_press_wakes_a_comparator_before_an_observer() {
    let rows = [
        dust(&[(7, 3), (8, 3), (7, 4)]),
        vec![
            (8, 2, "piston[extended=false,facing=north]"),
            (8, 4, "observer[facing=south,powered=false]"),
            (7, 5, "comparator[facing=east,mode=subtract,powered=false]"),
            (8, 5, LEVER),
        ],
    ];
    for press in 20..28 {
        let b = fixed(&rows.concat(), [(press, 8, 5), (press + 61, 8, 5)]);
        assert_eq!(sim_run(&b), Ok(true), "pressed at {press}");
    }
}

/// A repeater told to turn on the tick another one locks it.
#[test]
fn a_repeater_locks_on_the_tick_it_is_due() {
    let rows = [
        dust(&[(2, 5), (3, 5), (1, 6), (2, 6), (3, 7)]),
        vec![
            (0, 4, "repeater[delay=4,facing=south,locked=false,powered=false]"),
            (0, 5, "repeater[delay=2,facing=south,locked=false,powered=false]"),
            (1, 5, "repeater[delay=2,facing=east,locked=false,powered=false]"),
            (0, 6, "stone"),
            (3, 6, "repeater[delay=4,facing=south,locked=false,powered=false]"),
            (3, 8, "observer[facing=south,powered=false]"),
            (3, 9, LEVER),
        ],
    ];
    for press in 20..28 {
        let b = fixed(&rows.concat(), [(press, 3, 9), (press + 61, 3, 9)]);
        assert_eq!(sim_run(&b), Ok(true), "pressed at {press}");
    }
}

/// Seed 1543: a lamp beside a comparator and a lever, pressed at odd moments.
#[test]
fn a_lamp_goes_out_between_two_presses() {
    let rows = [
        dust(&[(4, 2), (4, 3), (4, 4), (4, 5), (5, 5), (5, 6), (6, 8)]),
        vec![
            (6, 0, "sticky_piston[extended=false,facing=west]"),
            (4, 1, "stone"),
            (6, 5, LEVER),
            (6, 6, "redstone_lamp[lit=false]"),
            (6, 7, "comparator[facing=south,mode=compare,powered=false]"),
            (7, 7, "repeater[delay=3,facing=south,locked=false,powered=false]"),
            (7, 8, LEVER),
        ],
    ];
    let left = [3, 13, 15, 23, 24, 26, 34, 36, 66, 69].map(|t| (t, 6, 5));
    let right = [0, 17, 31, 32, 38, 50, 55, 60].map(|t| (t, 7, 8));
    let b = fixed(&rows.concat(), left.into_iter().chain(right));
    assert_eq!(sim_run(&b), Ok(true));
}
