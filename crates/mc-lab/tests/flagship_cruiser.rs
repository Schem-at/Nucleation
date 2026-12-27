//! The flagship cruiser: its design, its proof, and the files made from it.
//!
//! The ship and both stations are built here, block by block, and flown in
//! `mc-tick`. `research/slimestone-cruiser/` holds what comes out: the layout as
//! slime IR, the self-test, and the schematic. A test below fails if the first
//! two fall behind this file; `research/slimestone-cruiser/build.sh` rewrites
//! all three.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use mc_lab::slimestone::{
    analyze, dock_solver, optimize_adhesion, AdhesionReport, BlockMap, Cell, FlightConfig,
    FlightReport, IslandKind, Kick, PushFailure, SlimeIr, Verdict, View,
};
use mc_tick::{Dir, Pos, Simulation, Structure};
use serde_json::{json, Value};

/// Blocks between the two docks.
const DISTANCE: i32 = 48;
/// The lever that holds the ship at home while it is on.
const LEVER: Cell = [-5, 3, -2];
/// The minecart parked in the bay, on the honey lane. Honey carries what stands on
/// it; on the slime lane the same cart is left behind.
const CART: [f64; 3] = [-1.0, 0.9375, 0.5];
/// When the lever is let go, and when it is put back.
const RELEASE: u64 = 2;
const HOLD: u64 = 200;
/// Long enough for a round trip.
const TRIP: u64 = 1200;

const DUST: &str = "redstone_wire[east=none,north=none,power=0,south=none,west=none]";

/// Writes blocks for one half of the build; the other half is its reflection
/// across the seam between the lanes, at `z = 0.5`.
struct Side<'a> {
    map: &'a mut BlockMap,
    south: bool,
    shift: i32,
}

impl Side<'_> {
    /// `z` counts from the north lane outwards: 0 is the lane, -1 outboard of it.
    fn set(&mut self, x: i32, y: i32, z: i32, block: &str) {
        let z = if self.south { 1 - z } else { z };
        self.map.set([x + self.shift, y, z], block);
    }

    /// Away from the centre line, and towards it.
    fn out(&self) -> &'static str {
        if self.south {
            "south"
        } else {
            "north"
        }
    }
}

/// Seventy-two blocks: three segments of twelve in each of two lanes.
///
/// Slime and honey alternate along the ship and across it, so no segment can
/// drag its neighbour whichever way it moves.
fn ship() -> BlockMap {
    let mut map = BlockMap::new();
    for south in [false, true] {
        let (heart, ends) =
            if south { ("honey_block", "slime_block") } else { ("slime_block", "honey_block") };
        let mut s = Side { map: &mut map, south, shift: 0 };

        // Engine room. The observer lights the lamp each time the segment lands,
        // and the lamp fires both pistons: one shoves, the other reaches back.
        s.set(0, 0, 0, "sticky_piston[facing=west]");
        s.set(1, 0, 0, "redstone_lamp[lit=false]");
        s.set(2, 0, 0, "sticky_piston[facing=east]");
        s.set(1, 0, -1, &format!("observer[facing={}]", s.out()));
        s.set(1, 1, -1, heart);
        (0..3).for_each(|x| s.set(x, 1, 0, heart));
        // The bridge on top of it, with the masthead light.
        s.set(0, 2, 0, "white_concrete");
        s.set(1, 2, 0, heart);
        s.set(2, 2, 0, "light_blue_stained_glass");
        s.set(1, 3, 0, "copper_bulb[lit=true,powered=false]");

        // Bow, with the piston that brings the engine room along.
        (3..6).for_each(|x| s.set(x, 0, 0, ends));
        s.set(3, 1, 0, "sticky_piston[facing=west]");
        s.set(4, 1, 0, "observer[facing=east]");
        s.set(6, 0, 0, "copper_bulb[lit=true,powered=false]");
        // Nothing sticks to glazed terracotta. Each piece rides because it is
        // caught, fore and aft, between two blocks of its own segment.
        s.set(3, 0, -1, "blue_concrete");
        s.set(4, 0, -1, "blue_glazed_terracotta[facing=east]");
        s.set(5, 0, -1, ends);
        s.set(6, 0, -1, "blue_concrete");
        s.set(5, -1, -1, "blue_concrete");
        s.set(5, 0, -2, "white_concrete");

        // Stern: an open bay two blocks long, then the aft cabin.
        (-3..0).for_each(|x| s.set(x, 0, 0, ends));
        s.set(-3, 1, 0, ends);
        s.set(-3, 0, -1, ends);
        s.set(-1, 0, -1, "blue_concrete");
        s.set(-2, 0, -1, "blue_glazed_terracotta[facing=east]");
        s.set(-3, 1, -1, "white_concrete");
        s.set(-3, 2, 0, "copper_bulb[lit=true,powered=false]");
        s.set(-4, 0, 0, "blue_concrete");
        s.set(-4, 1, 0, "white_concrete");
        s.set(-4, 0, -1, "blue_concrete");
    }
    map
}

/// A dock, the sensor that knows the ship is in, and the circuit that sends it
/// off again two seconds later.
///
/// ```text
/// sensor -> bulb -> comparator (less the hold lever) -> 40 ticks -> lamp
///        -> observer -> obsidian against the ship's piston
/// ```
///
/// The bulb is the memory: the ship's end arriving flips it on, leaving flips it
/// off. The last observer makes the two-tick pulse a sticky piston needs to let
/// go of what it pushed. Its signal reaches the ship through obsidian, which the
/// ship can slide along without sticking.
fn station(map: &mut BlockMap, home: bool) {
    let shift = if home { 0 } else { DISTANCE };
    // Outwards from the ship along the line.
    let (dock, out) = if home { (-5, -1) } else { (7, 1) };
    let (inward, outward) = if home { ("east", "west") } else { ("west", "east") };
    let sensor = if home { 2 } else { 1 };
    // Each circuit runs back alongside the hull, to end under this piston.
    let pad = if home { 2 } else { 0 };
    let turn = dock + (sensor + 2) * out;

    for south in [false, true] {
        let mut s = Side { map, south, shift };
        let floor = "smooth_quartz";
        for z in [-1, 0] {
            s.set(dock, 0, z, "obsidian");
        }
        s.set(dock - out, sensor, 0, "observer[facing=down]");
        s.set(dock - out, sensor + 1, 0, &format!("copper_bulb[lit={home},powered=false]"));

        // Across to this side, and through forty ticks of repeaters.
        for z in -5..=0 {
            s.set(turn, 0, z, DUST);
            s.set(turn, -1, z, floor);
        }
        for i in 1..=5 {
            let repeater = format!("repeater[delay=4,facing={outward},locked=false,powered=false]");
            s.set(turn - out * i, 0, -5, &repeater);
            s.set(turn - out * i, -1, -5, floor);
        }
        // Down below the keel.
        let (mut x, mut y) = (turn - out * 6, 0);
        let mut run = vec![(x, y)];
        while !home && x > 3 {
            x -= out;
            run.push((x, y));
        }
        while x != pad {
            x -= out;
            y = (y - 1).max(-3);
            run.push((x, y));
        }
        for (x, y) in run {
            s.set(x, y, -5, DUST);
            s.set(x, y - 1, -5, floor);
        }
        for z in -4..=-1 {
            s.set(pad, -3, z, DUST);
            s.set(pad, -4, z, floor);
        }
        s.set(pad, -3, 0, "redstone_lamp[lit=false]");
        s.set(pad, -2, 0, "observer[facing=down]");
        s.set(pad, -1, 0, "obsidian");

        // Eastbound, the bow leads and pulls the rest. Westbound the stern
        // leads, and the bow has to be told to shove once it has gone.
        if !home {
            let north = s.out();
            let repeater = format!("repeater[delay=4,facing={north},locked=false,powered=false]");
            s.set(3, 0, -4, &repeater);
            s.set(3, -1, -4, floor);
            s.set(3, 0, -3, floor);
            s.set(3, 1, -3, "redstone_lamp[lit=false]");
            s.set(3, 1, -2, &format!("observer[facing={north}]"));
            s.set(3, 1, -1, "obsidian");
        }
        dress(&mut s, home);
    }

    // One sensor's bulb is read; the other only shines.
    let mut s = Side { map, south: false, shift };
    let y = sensor + 1;
    s.set(dock, y, 0, &format!("comparator[facing={inward},mode=subtract,powered=false]"));
    s.set(dock, y, -1, &format!("repeater[delay=1,facing=north,locked=false,powered={home}]"));
    s.set(dock, y, -2, &format!("lever[face=floor,facing=north,powered={home}]"));
    (-2..=0).for_each(|z| s.set(dock, y - 1, z, "smooth_quartz"));
    for i in 1..=sensor + 1 {
        s.set(dock + i * out, y + 1 - i, 0, DUST);
        s.set(dock + i * out, y - i, 0, "smooth_quartz");
    }
}

/// The pier: foundations, a promenade outside the machinery, and four pylons.
fn dress(s: &mut Side, home: bool) {
    let (from, to) = if home { (-10, 4) } else { (-2, 11) };
    for x in from..=to {
        for z in -7..=0 {
            s.set(x, -5, z, if z == -7 { "polished_deepslate" } else { "deepslate_tiles" });
        }
        for y in -4..=-2 {
            s.set(x, y, -7, if y == -2 { "polished_deepslate" } else { "deepslate_tiles" });
        }
        let tile = if x.rem_euclid(2) == 0 { "north" } else { "east" };
        s.set(x, -1, -7, &format!("blue_glazed_terracotta[facing={tile}]"));
        if (x - from) % 3 == 1 {
            s.set(x, 0, -7, "sea_lantern");
        } else {
            s.set(x, 0, -7, "quartz_block");
        }
    }
    for x in [from, to] {
        for y in 1..=4 {
            s.set(x, y, -7, "quartz_pillar[axis=y]");
        }
        s.set(x, 5, -7, "sea_lantern");
        s.set(x, 6, -7, "blue_concrete");
    }
}

/// Lit buoys either side of the open water between the stations.
fn buoys(map: &mut BlockMap) {
    for x in (10..DISTANCE - 4).step_by(8) {
        for south in [false, true] {
            let mut s = Side { map, south, shift: 0 };
            s.set(x, -5, -5, "polished_deepslate");
            s.set(x, -4, -5, "blue_glazed_terracotta[facing=north]");
            s.set(x, -3, -5, "sea_lantern");
        }
    }
}

/// Everything as drawn, with whichever `ship` is handed in at the home dock.
fn drawn(ship: &BlockMap) -> BlockMap {
    let mut map = ship.clone();
    station(&mut map, true);
    station(&mut map, false);
    buoys(&mut map);
    map
}

/// The build as it lies at rest with the ship held at home.
///
/// Dust is drawn as dots and takes its shape from its neighbours once a signal
/// has been through it, so this is the drawing after one round trip.
fn build() -> BlockMap {
    let drawn = drawn(&ship());
    let (snbt, offset) = drawn.to_snbt();
    let structure = Structure::parse(&snbt).unwrap();
    let mut sim = Simulation::new(structure.bounds(4));
    let (registry, world) = sim.registry_and_world_mut();
    structure.place(world, registry, Pos::new(0, 0, 0));
    mc_tick::intern_companions(sim.registry_mut());
    let mut table = std::mem::take(sim.behaviours_mut());
    mc_tick::register_all_at(sim.registry_mut(), &mut table, Pos::new(0, 0, 0));
    *sim.behaviours_mut() = table;
    assert_eq!(sim.unknown_report(), None);
    let order = structure.placement_order(
        mc_tick::vanilla::is_collision_full_cube,
        mc_tick::vanilla::has_dynamic_shape,
    );
    sim.place_on_place(&order);
    let at = Pos::new(LEVER[0] - offset[0], LEVER[1] - offset[1], LEVER[2] - offset[2]);
    for tick in 0..TRIP {
        if tick == RELEASE || tick == HOLD {
            sim.use_block(at);
        }
        sim.step();
    }
    assert!(sim.is_quiescent());
    let block = |(at, state): (Pos, _)| {
        ([at.x, at.y, at.z], sim.registry().descriptor(state).unwrap().to_string())
    };
    let rest: BlockMap = sim.world().iter_non_air().map(block).collect();
    let rest = rest.translated(offset);
    assert_eq!(rest.len(), drawn.len());
    for ((at, was), (now_at, now)) in drawn.iter().zip(rest.iter()) {
        let dust = was.contains("redstone_wire") && now.contains("redstone_wire");
        assert!(at == now_at && (dust || was == now), "{at:?}: {was} became {now}");
    }
    rest
}

fn lever(on: bool, tick: u64) -> Kick {
    let block = format!("lever[face=floor,facing=north,powered={on}]");
    Kick { pos: LEVER, block, on: tick, off: None }
}

fn fly(map: &BlockMap, kicks: Vec<Kick>, ticks: u64) -> FlightReport {
    analyze(map, &FlightConfig { ticks, ..FlightConfig::kicked(kicks) }).unwrap()
}

fn round_trip(map: &BlockMap) -> FlightReport {
    fly(map, vec![lever(false, RELEASE), lever(true, HOLD)], TRIP)
}

/// The tick the ship came to rest at the far dock.
fn docked_far(report: &FlightReport) -> u64 {
    report.trajectory.iter().find(|p| p.min[0] == DISTANCE - 4).expect("it gets there").tick
}

/// Whole, on time, never overloaded, and refused only by the docks.
fn assert_perfect_trip(report: &FlightReport) {
    assert_eq!(report.verdict, Verdict::Returning, "{:?} {:?}", report.jams, report.left_behind);
    assert!(report.settled && report.left_behind.is_empty());
    let reach = report.trajectory.iter().map(|p| p.max[0]).max();
    assert_eq!(reach, Some(6 + DISTANCE));

    assert_eq!(report.pistons.len(), 6);
    for piston in &report.pistons {
        assert_eq!((piston.max_push, piston.max_pull, piston.headroom), (12, 12, 0), "{piston:?}");
        assert_eq!((piston.extends, piston.retracts), (96, 96), "{piston:?}");
    }
    // Coming to rest against obsidian means trying the next stroke and being
    // refused. That may happen at a dock, and nowhere else.
    for jam in &report.jams {
        assert_eq!(jam.reason, PushFailure::ImmovableBlock, "{jam:?}");
        assert_eq!(jam.blocker, "minecraft:obsidian", "{jam:?}");
        assert!([0, DISTANCE].contains(&(jam.pos[0] - jam.piston[0])), "{jam:?}");
    }
    assert_eq!(report.jams.len(), 6);
}

#[test]
fn six_segments_of_exactly_twelve_blocks() {
    let ship = ship();
    assert_eq!(ship.len(), 72);
    let report = AdhesionReport::of(&ship).unwrap();
    let kinds = |kind| report.islands.iter().filter(|i| i.kind == kind).count();
    assert_eq!((kinds(IslandKind::Slime), kinds(IslandKind::Honey)), (3, 3));
    // The lanes touch along their whole length and still do not hold together.
    let lanes = report.clusters.iter().filter(|c| !c.pistons.is_empty());
    assert_eq!(lanes.map(|c| (c.islands.len(), c.blocks.len())).collect::<Vec<_>>(), [(3, 36); 2]);
}

#[test]
fn it_launches_docks_turns_and_comes_home_whole() {
    let build = build();
    let report = round_trip(&build);
    assert_perfect_trip(&report);
    // Under way the bow moves up one block every ten ticks, without a miss.
    let far = docked_far(&report);
    let mut bow: Vec<(i32, u64)> = Vec::new();
    for p in report.trajectory.iter().filter(|p| p.tick <= far) {
        if bow.last().is_none_or(|(x, _)| *x != p.max[0]) {
            bow.push((p.max[0], p.tick));
        }
    }
    assert_eq!(bow.len() as i32, DISTANCE + 1);
    assert!(bow[1..].windows(2).all(|w| w[1].0 == w[0].0 + 1 && w[1].1 == w[0].1 + 10), "{bow:?}");
}

#[test]
fn it_waits_while_held_and_shuttles_while_not() {
    let build = build();
    let held = fly(&build, Vec::new(), 400);
    assert_eq!((held.verdict, held.first_motion, held.settled), (Verdict::Stalled, None, true));

    // Nobody touches the lever again: two round trips and still whole.
    let shuttle = fly(&build, vec![lever(false, RELEASE)], 2600);
    assert!(shuttle.left_behind.is_empty() && !shuttle.settled);
    let turns = |x: i32| {
        let at: Vec<bool> = shuttle.trajectory.iter().map(|p| p.min[0] == x).collect();
        at.windows(2).filter(|w| !w[0] && w[1]).count()
    };
    assert_eq!((turns(DISTANCE - 4), turns(-4)), (3, 2));
    assert!(shuttle.jams.iter().all(|j| j.blocker == "minecraft:obsidian"));
    assert!(shuttle.pistons.iter().all(|p| p.headroom == 0));
}

/// The solver, given only the ship, fires the same pistons in the same order
/// with the same delay as the stations built here.
#[test]
fn the_dock_solver_agrees_with_the_stations() {
    let plan = dock_solver(&ship(), Dir::East, DISTANCE as u32).unwrap();
    let fired = |s: &mc_lab::slimestone::Station| -> BTreeSet<(u64, Cell)> {
        s.triggers.iter().map(|t| (t.delay, t.device)).collect()
    };
    assert_eq!(fired(&plan.home), [(0, [2, 0, 0]), (0, [2, 0, 1])].into());
    let d = DISTANCE;
    assert_eq!(
        fired(&plan.away),
        [(0, [d, 0, 0]), (0, [d, 0, 1]), (8, [d + 3, 1, 0]), (8, [d + 3, 1, 1])].into()
    );
    let build = build();
    for t in plan.home.triggers.iter().chain(plan.away.triggers.iter().filter(|t| t.delay == 0)) {
        assert_eq!(build.get(t.pos), Some("minecraft:obsidian"), "{t:?}");
    }
    assert_eq!(plan.round_trip.verdict, Verdict::Returning);
}

/// Cast in slime alone the ship is one lump. The solver makes it fly again.
#[test]
fn a_ship_all_of_slime_is_rescued_by_the_optimizer() {
    let slime: BlockMap = ship().iter().map(|(at, d)| (at, d.replace("honey", "slime"))).collect();
    let stuck = round_trip(&drawn(&slime));
    assert_ne!(stuck.verdict, Verdict::Returning);

    let plan = optimize_adhesion(&slime).unwrap();
    assert!(plan.load_before > 12, "{}", plan.load_before);
    assert_eq!((plan.load_after, plan.islands.len(), plan.strokes.len()), (12, 6, 6));
    assert_perfect_trip(&round_trip(&drawn(&plan.blocks)));
}

// The files.

fn folder() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../research/slimestone-cruiser")
}

fn layout_text(build: &BlockMap) -> String {
    SlimeIr::from_blocks_in(build, View::Front).to_text()
}

/// The self-test that travels in the schematic, in the schematic's coordinates.
fn self_test(build: &BlockMap) -> String {
    let (lo, hi) = build.bounds().unwrap();
    let at = |c: Cell| -> Cell { std::array::from_fn(|i| c[i] - lo[i]) };
    let trip = round_trip(build);
    let far = docked_far(&trip) + 12;
    let home = trip.ticks + 40;
    let press = |tick: u64| json!({ "tick": tick, "use": at(LEVER) });
    let ship_at = |tick: u64, by: i32| {
        let blocks: BTreeMap<String, Value> = ship()
            .iter()
            .map(|(c, d)| {
                let [x, y, z] = at([c[0] + by, c[1], c[2]]);
                (format!("{x},{y},{z}"), json!(d))
            })
            .collect();
        json!({ "tick": tick, "expect": "blocks", "blocks": blocks })
    };
    let berth = |tick: u64, by: i32| {
        // The water the ship lies in, clear of everything the stations own.
        let region = [at([-4 + by, 0, -1]), at([6 + by, 0, 2])];
        json!({ "tick": tick, "expect": "air", "region": region })
    };
    let cart_at = |tick: u64, by: i32| {
        let cell = at([CART[0].floor() as i32 + by, 0, 0]);
        json!({ "tick": tick, "expect": "entities", "entities": [
            { "kind": "minecraft:minecart", "region": [cell, cell], "count": 1 }
        ] })
    };
    // One lap of the shuttle, dock to dock and back.
    let laps = fly(build, vec![lever(false, RELEASE)], 2 * TRIP);
    let starts: Vec<u64> = laps
        .trajectory
        .windows(2)
        .filter(|w| w[0].min[0] == -4 && w[1].min[0] > -4)
        .map(|w| w[1].tick)
        .collect();
    let lap = starts[1] - starts[0];

    let cases = json!([
        {
            "name": "held at home, nothing moves and nothing is pending",
            "settle": "in-world",
            "checks": [
                { "tick": 300, "expect": "changes", "count": 0 },
                { "tick": 300, "expect": "quiescent" },
                ship_at(300, 0),
                cart_at(300, 0)
            ]
        },
        {
            "name": "lever off and on again: 48 blocks out, docks, turns by itself, 48 home, all 72 blocks and the cart in place",
            "settle": "in-world",
            "actions": [press(RELEASE), press(HOLD)],
            "checks": [
                berth(300, 0),
                berth(300, DISTANCE),
                berth(far, 0),
                ship_at(far, DISTANCE),
                cart_at(far, DISTANCE),
                berth(home - 300, DISTANCE),
                ship_at(home, 0),
                cart_at(home, 0),
                { "tick": home, "expect": "initial" },
                { "tick": home, "expect": "quiescent" }
            ]
        },
        {
            "name": "lever left off: it shuttles, and every lap is the same as the last",
            "settle": "in-world",
            "actions": [press(RELEASE)],
            "checks": [
                ship_at(far, DISTANCE),
                { "tick": 400, "expect": "changed" },
                { "tick": 400 + lap, "expect": "same-as", "as_tick": 400 },
                ship_at(far + lap, DISTANCE),
                { "tick": 400 + 2 * lap, "expect": "same-as", "as_tick": 400 },
                cart_at(far + 2 * lap, DISTANCE)
            ]
        },
        {
            "name": "pasted into a world, with no block updates, it waits for the lever and makes the trip",
            "settle": "quiet",
            "actions": [press(100), press(300)],
            "checks": [
                { "tick": 100, "expect": "initial" },
                { "tick": 100, "expect": "quiescent" },
                ship_at(far + 98, DISTANCE),
                { "tick": home + 98, "expect": "initial" },
                { "tick": home + 98, "expect": "quiescent" }
            ]
        }
    ]);
    assert!(hi[0] - lo[0] < 80);
    serde_json::to_string_pretty(&cases).unwrap() + "\n"
}

#[test]
fn the_files_in_research_are_this_build() {
    let build = build();
    for (name, want) in [
        ("flagship_cruiser.slime", layout_text(&build)),
        ("flagship_cruiser.test.json", self_test(&build)),
    ] {
        let have = std::fs::read_to_string(folder().join(name)).unwrap_or_default();
        assert!(have == want, "{name} is out of date: run research/slimestone-cruiser/build.sh");
    }
    let layout = std::fs::read_to_string(folder().join("flagship_cruiser.slime")).unwrap();
    assert_eq!(SlimeIr::parse(&layout).unwrap().to_blocks().unwrap(), build);
}

/// Not a test: `build.sh` runs it to write the files. `CRUISER_SNBT` names the
/// structure file it then turns into the schematic.
#[test]
#[ignore = "writes files; run by build.sh"]
fn write_the_files() {
    let build = build();
    std::fs::write(folder().join("flagship_cruiser.slime"), layout_text(&build)).unwrap();
    std::fs::write(folder().join("flagship_cruiser.test.json"), self_test(&build)).unwrap();
    if let Ok(path) = std::env::var("CRUISER_SNBT") {
        std::fs::write(path, structure_text(&build)).unwrap();
    }
}

/// Structure SNBT in the gametest spelling, which is what `nucleation port` reads.
fn structure_text(build: &BlockMap) -> String {
    let (lo, hi) = build.bounds().unwrap();
    let spelled = |d: &str| d.replace('[', "{").replace(']', "}").replace('=', ":");
    let palette: BTreeSet<String> = build.iter().map(|(_, d)| spelled(d)).collect();
    let quoted: Vec<String> = palette.iter().map(|d| format!("\"{d}\"")).collect();
    let data: Vec<String> = build
        .iter()
        .map(|(at, d)| {
            let [x, y, z]: Cell = std::array::from_fn(|i| at[i] - lo[i]);
            format!("{{pos: [{x}, {y}, {z}], state: \"{}\"}}", spelled(d))
        })
        .collect();
    let [x, y, z]: Cell = std::array::from_fn(|i| hi[i] - lo[i] + 1);
    let pos: [f64; 3] = std::array::from_fn(|i| CART[i] - f64::from(lo[i]));
    let in_block = pos.map(|p| p.floor() as i32);
    let pos = format!("[{}d, {}d, {}d]", pos[0], pos[1], pos[2]);
    let cart = format!(
        "{{blockPos: {in_block:?}, pos: {pos}, nbt: {{id: \"minecraft:minecart\", OnGround: 1b, \
         Motion: [0.0d, 0.0d, 0.0d], Pos: {pos}}}}}"
    );
    format!(
        "{{DataVersion: 4903, size: [{x}, {y}, {z}], data: [{}], entities: [{cart}], palette: [{}]}}",
        data.join(", "),
        quoted.join(", ")
    )
}
