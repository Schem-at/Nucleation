//! The flagship elevator: its design, its proof, and the files made from it.
//!
//! Three floors, a call button on each, and a slime and honey car that stops
//! where it is called. Everything is built here, block by block, and run in
//! `mc-tick`. `research/slimestone-cruiser/build.sh` writes the files.

use std::collections::BTreeMap;

use mc_lab::slimestone::{
    analyze, AdhesionReport, BlockMap, Cell, FlightConfig, IslandKind, Kick, PushFailure, SlimeIr,
    View,
};
use serde_json::{json, Value};

mod flagship;
use flagship::{at_rest, folder, structure_text, Site};

const FLOORS: i32 = 3;
/// Blocks from one floor to the next.
const PITCH: i32 = 7;

/// A minecart on the honey half of the deck, for a passenger.
const CART: [f64; 3] = [0.5, 3.9375, 1.0];
/// Long enough for the longest trip and for the wiring to settle after it.
const TRIP: u64 = 300;

const DOT: &str = "redstone_wire[east=none,north=none,power=0,south=none,west=none]";
const CROSS: &str = "redstone_wire[east=side,north=side,power=0,south=side,west=side]";
/// What wiring stands on.
const BASE: &str = "smooth_stone";

/// Fifteen blocks. Honey above and slime below, so the halves never hold on to
/// each other.
fn car() -> BlockMap {
    [
        // Upper half: honey, and the deck around it.
        ([0, 2, 0], "honey_block"),
        ([0, 3, 0], "honey_block"),
        ([0, 3, 1], "honey_block"),
        ([1, 2, 0], "sticky_piston[facing=down]"),
        ([1, 3, 0], "observer[facing=up]"),
        ([1, 3, 1], "white_concrete"),
        ([-1, 3, 1], "white_concrete"),
        ([-1, 3, 0], "redstone_block"),
        // Lower half: slime.
        ([1, 0, 0], "slime_block"),
        ([1, 1, 0], "slime_block"),
        ([1, 0, 1], "slime_block"),
        ([0, 1, 0], "sticky_piston[facing=up]"),
        ([0, 0, 0], "observer[facing=down]"),
        ([2, 0, 1], "orange_concrete"),
        ([2, 0, 0], "redstone_block"),
    ]
    .into_iter()
    .collect()
}

/// Writes blocks relative to one floor, and refuses to write a cell twice.
struct Floor<'a> {
    map: &'a mut BlockMap,
    y: i32,
}

impl Floor<'_> {
    fn set(&mut self, [x, y, z]: Cell, block: &str) {
        let at = [x, y + self.y, z];
        let was = self.map.get(at).map(str::to_string);
        self.map.set(at, block);
        if let Some(was) = was {
            assert_eq!(self.map.get(at), Some(was.as_str()), "{at:?} is taken");
        }
    }

    /// Only where there is nothing yet.
    fn fill(&mut self, [x, y, z]: Cell, block: &str) {
        if self.map.get([x, y + self.y, z]).is_none() {
            self.set([x, y, z], block);
        }
    }

    /// Something that needs a floor under it.
    fn lay(&mut self, [x, y, z]: Cell, block: &str) {
        self.set([x, y, z], block);
        self.fill([x, y - 1, z], BASE);
    }

    fn dust(&mut self, cells: &[Cell]) {
        cells.iter().for_each(|at| self.lay(*at, DOT));
    }
}

/// `facing` is where a diode takes its input from.
fn repeater(facing: &str, delay: i32) -> String {
    format!("repeater[delay={delay},facing={facing},locked=false,powered=false]")
}

fn comparator(facing: &str, mode: &str) -> String {
    format!("comparator[facing={facing},mode={mode},powered=false]")
}

fn floor(map: &mut BlockMap, n: i32) {
    let (bottom, top) = (n == 0, n == FLOORS - 1);
    let mut f = Floor { map, y: n * PITCH };
    let f = &mut f;

    // Stops. The car's redstone block beside a comparator says it is here; no
    // signal at the comparator's side says it is wanted here.
    f.lay([-2, 3, 0], &comparator("east", "subtract"));
    f.set([-3, 3, 0], BASE);
    f.lay([-3, 3, 1], CROSS);
    f.set([-2, 3, 1], BASE);
    f.set([-2, 4, 1], "piston[facing=east]");
    f.lay([3, 0, 0], &comparator("west", "subtract"));
    f.set([4, 0, 0], BASE);
    f.lay([4, 0, 1], CROSS);
    f.set([3, 0, 1], BASE);
    f.set([3, -1, 1], "piston[facing=west]");

    // The button, down behind the wall to the gate in front of the call bulb.
    f.set([-5, 5, 2], BASE);
    f.set([-5, 5, 3], "stone_button[face=wall,facing=south,powered=false]");
    f.dust(&[[-5, 5, 1], [-6, 4, 1], [-6, 3, 0], [-6, 2, -1]]);
    f.dust(&[[-5, 1, -1], [-4, 1, -1], [-4, 1, -2], [-4, 1, -3]]);

    // The call is held in a bulb. The gate shuts while any floor is calling.
    f.set([-4, 1, -5], "copper_bulb[lit=false,powered=false]");
    f.lay([-4, 1, -4], &comparator("south", "subtract"));

    // Arrival clears it.
    f.dust(&[[-4, 3, 0], [-4, 3, -3], [-4, 3, -4], [-4, 3, -5]]);
    f.lay([-4, 3, -1], &repeater("south", 4));
    f.lay([-4, 3, -2], &repeater("south", 4));

    // The floor to go to is the lowest that calls: a call here, and none below.
    // Both stops of that floor are armed.
    f.lay([-4, 1, -6], &comparator("south", "subtract"));
    f.dust(&[[-4, 1, -7], [-3, 2, -7]]);
    for x in -2..=3 {
        f.dust(&[[x, if x == 1 { 4 } else { 3 }, -7]]);
    }
    f.dust(&[[-2, 3, -6], [-2, 3, -5], [-2, 3, -4]]);
    f.set([-2, 3, -3], BASE);
    f.set([-2, 3, -2], "redstone_wall_torch[facing=south,lit=true]");
    f.lay([-2, 3, -1], &repeater("north", 1).replace("powered=false", "powered=true"));
    f.dust(&[[3, 3, -6], [3, 3, -5], [3, 3, -4], [3, 3, -3], [3, 2, -2]]);
    f.set([4, 1, -2], "redstone_wall_torch[facing=east,lit=true]");
    f.dust(&[[4, 0, -2], [3, 0, -2]]);
    f.lay([3, 0, -1], &repeater("north", 1).replace("powered=false", "powered=true"));

    // Calls from here or below, on their way up.
    f.lay([-3, 1, -5], &comparator("west", "compare"));
    f.lay([-2, 1, -5], &repeater("west", 1));
    f.dust(&[[-1, 1, -5], [-1, 1, -4], [-2, 1, -4], [-3, 1, -4]]);
    if !top {
        // Glass, because a solid block under dust would light the lamp beside it.
        f.set([-1, 1, -3], "white_stained_glass");
        f.set([0, 2, -3], "white_stained_glass");
        f.dust(&[[-1, 2, -3], [0, 3, -3], [0, 4, -4], [0, 5, -5], [0, 6, -6], [0, 6, -7]]);
        f.lay([0, 6, -8], &repeater("south", 1));
        f.dust(&[[0, 6, -9]]);
    }
    if !bottom {
        // Calls from below: go down.
        (-2..=1).for_each(|x| f.dust(&[[x, -1, -10]]));
        f.dust(&[[-2, 0, -9], [-2, 1, -8], [-2, 1, -7], [-2, 1, -6], [-1, 1, -7]]);
        f.lay([-3, 1, -6], &repeater("east", 1));
        f.lay([-1, 1, -6], &repeater("north", 1));
        f.dust(&[[1, 0, -9], [1, 1, -8], [1, 2, -7]]);
        (-6..=-4).for_each(|z| f.lay([1, 2, z], &repeater("north", 4)));
        f.set([1, 2, -3], "redstone_lamp[lit=false]");
        f.set([1, 2, -2], "observer[facing=north]");
        f.set([1, 2, -1], "obsidian");

        // Calls from here or above, on their way down.
        f.lay([-5, 1, -5], &comparator("east", "compare"));
        f.lay([-6, 1, -5], &repeater("east", 1));
        (0..7).for_each(|i| f.dust(&[[-7, 1 - i, -5 - i]]));
    }
    if !top {
        // Calls from above, and none from here or below: go up.
        f.dust(&[[-7, 1, -12], [-8, 1, -12], [-9, 1, -12], [-9, 1, -11], [-6, 1, -12]]);
        f.lay([-5, 1, -12], &repeater("west", 1));
        (-4..=0).for_each(|x| f.dust(&[[x, 1, -12]]));
        f.dust(&[[0, 1, -11], [0, 1, -10]]);
        (-9..=-6).for_each(|z| f.lay([0, 1, z], &repeater("north", 4)));
        f.lay([0, 1, -5], &comparator("north", "subtract"));
        f.lay([0, 1, -4], &repeater("north", 4));
        f.set([0, 1, -3], "redstone_lamp[lit=false]");
        f.set([0, 1, -2], "observer[facing=north]");
        f.set([0, 1, -1], "obsidian");

        f.lay([-9, 1, -10], &repeater("north", 1));
        (-9..=-3).for_each(|z| f.dust(&[[-9, 1, z]]));
        f.lay([-8, 1, -3], &repeater("west", 1));
        f.dust(&[[-7, 1, -3], [-6, 1, -3], [-6, 1, -4], [-5, 1, -4]]);
        if !bottom {
            f.lay([-7, 1, -4], &repeater("south", 1));
        }
    }

    // The bulb by the door is lit while the car is here.
    f.set([-1, 3, -1], &format!("redstone_lamp[lit={bottom}]"));
    f.set([-1, 4, -1], "observer[facing=down]");
    f.set([-1, 5, -1], BASE);
    for at in [[-2, 5, -1], [-3, 5, -1], [-3, 5, 0], [-3, 5, 1]] {
        f.set(at, DOT);
        f.set([at[0], 4, at[2]], "white_stained_glass");
    }
    f.set([-3, 5, 2], &format!("copper_bulb[lit={bottom},powered=false]"));
}

fn drawn() -> BlockMap {
    let mut map = car();
    (0..FLOORS).for_each(|n| floor(&mut map, n));
    dress(&mut map);
    map
}

/// The build as it lies at rest at the bottom, after a call from every floor.
///
/// The cart is aboard because `mc-tick` runs a world without entities through a
/// faster engine, which leaves some dust as a dot that the full one joins up.
fn build() -> BlockMap {
    let drawn = drawn();
    let mut site = Site::new(&drawn);
    site.park(CART);
    for n in [1, 2, 1, 0] {
        call(&mut site, n);
    }
    at_rest(&drawn, &site)
}

/// The shaft's frame, a landing at each floor, and a roof.
///
/// Beside the honey and slime, in front of them and behind, there is only glazed
/// terracotta: the one bright block that neither of them sticks to.
fn dress(map: &mut BlockMap) {
    let glazed = |facing| format!("cyan_glazed_terracotta[facing={facing}]");
    let top = PITCH * (FLOORS - 1);
    let mut f = Floor { map, y: 0 };
    for y in -1..=top + 8 {
        // Down the back wall, and at the four corners.
        for x in 0..=1 {
            f.fill([x, y, -1], &glazed(if (x + y) % 2 == 0 { "north" } else { "east" }));
        }
        for (x, z) in [(-2, 2), (3, 2), (3, -1)] {
            f.fill([x, y, z], &glazed(if y % 2 == 0 { "south" } else { "west" }));
        }
    }
    for n in 0..FLOORS {
        f.y = n * PITCH;
        // The sill the deck stops level with. Above it the shaft is open.
        (-1..=2).for_each(|x| f.fill([x, 3, 2], &glazed("south")));
        for x in -6..=5 {
            for z in 3..=5 {
                let edge = z == 5 || x == -6 || x == 5;
                f.fill([x, 3, z], if edge { "smooth_quartz" } else { "light_gray_concrete" });
            }
            if !(-2..=3).contains(&x) {
                (3..=6).for_each(|y| f.fill([x, y, 2], "white_concrete"));
                f.fill([x, 7, 2], "smooth_quartz");
            }
        }
        for x in [-6, 5] {
            f.fill([x, 3, 5], "sea_lantern");
            (4..=9).for_each(|y| f.fill([x, y, 5], "quartz_pillar[axis=y]"));
        }
        if n > 0 {
            (-5..=4).for_each(|x| f.fill([x, 4, 5], "cyan_stained_glass"));
            for x in [-6, 5] {
                (3..=4).for_each(|z| f.fill([x, 4, z], "cyan_stained_glass"));
            }
        }
    }
    // The ground, the plinth under the first landing, and the steps up to it.
    f.y = 0;
    for x in -10..=6 {
        for z in -13..=10 {
            f.fill(
                [x, -2, z],
                if (x + z) % 7 == 0 { "deepslate_tiles" } else { "polished_deepslate" },
            );
        }
    }
    for x in -6..=5 {
        for y in -1..=2 {
            f.fill([x, y, 5], "deepslate_tiles");
        }
    }
    for x in -4..=3 {
        for i in 0..4 {
            f.fill(
                [x, 2 - i, 6 + i],
                "smooth_quartz_stairs[facing=north,half=bottom,shape=straight,waterlogged=false]",
            );
            (-1..2 - i).for_each(|y| f.fill([x, y, 6 + i], "deepslate_tiles"));
        }
    }
    for x in [-6, 5] {
        for z in 2..=4 {
            (-1..=2).for_each(|y| f.fill([x, y, z], "deepslate_tiles"));
        }
    }
    // The roof, high enough for the deck and whoever is on it.
    f.y = top + 9;
    for x in -6..=5 {
        for z in -1..=5 {
            let edge = z == 5 || z == -1 || x == -6 || x == 5;
            f.fill([x, 0, z], if edge { "smooth_quartz" } else { "light_gray_concrete" });
        }
    }
    for (x, z) in [(-2, 2), (3, 2), (-2, -1), (3, -1), (-6, 5), (5, 5)] {
        f.fill([x, 1, z], "sea_lantern");
    }
}

fn button(n: i32) -> Cell {
    [-5, n * PITCH + 5, 3]
}

/// Press the button at floor `n` and give the car time to come.
fn call(site: &mut Site, n: i32) {
    site.click(button(n));
    run(site, TRIP);
}

fn run(site: &mut Site, ticks: u64) {
    for _ in 0..ticks {
        site.sim.step();
    }
}

/// The floor the car is standing at, whole, with nothing left to happen.
fn standing_at(site: &Site) -> Option<i32> {
    let blocks = site.blocks();
    let whole = |n: &i32| {
        car().translated([0, n * PITCH, 0]).iter().all(|(at, d)| blocks.get(at) == Some(d))
    };
    (0..FLOORS).find(whole).filter(|_| site.sim.is_quiescent())
}

/// Which of the bulbs by the doors are lit.
fn lit(site: &Site) -> Vec<i32> {
    let blocks = site.blocks();
    let bulb = |n: &i32| blocks.get([-3, n * PITCH + 5, 2]).unwrap().contains("lit=true");
    (0..FLOORS).filter(bulb).collect()
}

fn pairs() -> impl Iterator<Item = (i32, i32)> {
    (0..FLOORS).flat_map(|a| (0..FLOORS).map(move |b| (a, b))).filter(|(a, b)| a != b)
}

#[test]
fn two_halves_that_never_hold_on_to_each_other() {
    let car = car();
    assert_eq!(car.len(), 15);
    let report = AdhesionReport::of(&car).unwrap();
    let kinds = |kind| report.islands.iter().filter(|i| i.kind == kind).count();
    assert_eq!((kinds(IslandKind::Slime), kinds(IslandKind::Honey)), (1, 1));
}

/// From every floor to every other: the car arrives whole, the right bulb is
/// lit, and the way back to the bottom leaves every block as it was.
#[test]
fn every_floor_is_reached_from_every_other() {
    let build = build();
    for (from, to) in pairs() {
        let mut site = Site::new(&build);
        run(&mut site, 20);
        assert!(site.sim.is_quiescent() && site.blocks() == build, "placing it woke it");
        for n in [from, to, 0] {
            call(&mut site, n);
            assert_eq!(standing_at(&site), Some(n), "{from} to {to}");
            assert_eq!(lit(&site), [n], "{from} to {to}");
        }
        assert!(site.blocks() == build, "{from} to {to}");
    }
}

/// A second call at any moment of a trip cannot hurt the car. Together with the
/// first it is served in its turn; later it is ignored. The next call works.
#[test]
fn a_second_call_at_any_moment_is_harmless() {
    let build = build();
    std::thread::scope(|scope| {
        for (from, to) in pairs() {
            let build = &build;
            scope.spawn(move || {
                let mut start = Site::new(build);
                call(&mut start, from);
                let start = start.blocks();
                for delay in (0..16).chain((16..200).step_by(13)) {
                    for second in 0..FLOORS {
                        let mut site = Site::new(&start);
                        site.click(button(to));
                        run(&mut site, delay);
                        site.click(button(second));
                        run(&mut site, 2 * TRIP);
                        let what = format!("{from} to {to}, {second} after {delay}");
                        let at = standing_at(&site);
                        assert!([Some(to), Some(second)].contains(&at), "{what}: {at:?}");
                        assert_eq!(lit(&site), [at.unwrap()], "{what}");
                        let next = (at.unwrap() + 1) % FLOORS;
                        call(&mut site, next);
                        assert_eq!(standing_at(&site), Some(next), "{what}, then {next}");
                    }
                }
            });
        }
    });
}

#[test]
fn called_from_everywhere_at_once_it_serves_the_lowest_first() {
    let mut site = Site::new(&build());
    call(&mut site, 1);
    (0..FLOORS).for_each(|n| site.click(button(n)));
    let mut stops = Vec::new();
    for _ in 0..4 * TRIP {
        site.sim.step();
        let lit = lit(&site);
        if lit.len() == 1 && stops.last() != Some(&lit[0]) {
            stops.push(lit[0]);
        }
    }
    assert_eq!(standing_at(&site), Some(2));
    // The first is where it was, and the second time it passes 1 it stops there.
    assert_eq!(stops, [1, 0, 1, 2]);
}

#[test]
fn a_minecart_rides_to_every_floor() {
    let build = build();
    let mut site = Site::new(&build);
    site.park(CART);
    let start = site.sim.minecarts()[0].pos;
    run(&mut site, 20);
    for n in [1, 2, 0, 2, 1, 0] {
        call(&mut site, n);
        let at = site.sim.minecarts()[0].pos;
        let want = [start[0], start[1] + f64::from(n * PITCH), start[2]];
        assert!((0..3).all(|i| (at[i] - want[i]).abs() < 1e-6), "floor {n}: {at:?}");
    }
    assert!(site.blocks() == build);
}

/// The same tour through the flight analyzer, which watches every stroke.
#[test]
fn no_block_is_left_behind_and_no_stroke_fails_under_way() {
    let build = build();
    // What the button does, done to the dust behind it.
    let press = |(i, n): (usize, i32)| Kick {
        pos: [-5, n * PITCH + 5, 0],
        block: "redstone_block".into(),
        on: 10 + i as u64 * TRIP,
        off: Some(30 + i as u64 * TRIP),
    };
    let kicks = [1, 2, 0, 2, 1, 0].into_iter().enumerate().map(press).collect();
    let config = FlightConfig { ticks: 6 * TRIP + 20, ..FlightConfig::kicked(kicks) };
    let report = analyze(&build, &config).unwrap();
    assert!(report.settled && report.left_behind.is_empty());
    // The car's own two pistons: one stroke a block, there and back.
    let mut loads: Vec<_> =
        report.pistons.iter().filter(|p| p.sticky).map(|p| (p.extends, p.max_push)).collect();
    loads.sort();
    assert_eq!(loads, [(56, 7), (56, 8)]);
    // Coming to a stop means trying the next stroke and being refused by the
    // floor's own piston head. That may happen at a floor, and nowhere else.
    for jam in &report.jams {
        assert_eq!(jam.reason, PushFailure::ExtendedPiston, "{jam:?}");
        assert!(jam.blocker.starts_with("minecraft:piston_head"), "{jam:?}");
    }
    assert_eq!(report.jams.len(), 6);
}

// The files.

fn layout_text(build: &BlockMap) -> String {
    SlimeIr::from_blocks_in(build, View::Front).to_text()
}

/// The self-test that travels in the schematic, in the schematic's coordinates.
fn self_test(build: &BlockMap) -> String {
    let (lo, _) = build.bounds().unwrap();
    let at = |c: Cell| -> Cell { std::array::from_fn(|i| c[i] - lo[i]) };
    let press = |tick: u64, n: i32| json!({ "tick": tick, "use": at(button(n)) });
    let car_at = |tick: u64, n: i32| {
        let blocks: BTreeMap<String, Value> = car()
            .iter()
            .map(|(c, d)| {
                let [x, y, z] = at([c[0], c[1] + n * PITCH, c[2]]);
                (format!("{x},{y},{z}"), json!(d))
            })
            .collect();
        json!({ "tick": tick, "expect": "blocks", "blocks": blocks })
    };
    let cart_at = |tick: u64, n: i32| {
        let cell = at([CART[0] as i32, CART[1] as i32 + n * PITCH, CART[2] as i32]);
        json!({ "tick": tick, "expect": "entities", "entities": [
            { "kind": "minecraft:minecart", "region": [cell, cell], "count": 1 }
        ] })
    };
    let still = |tick: u64| json!({ "tick": tick, "expect": "quiescent" });
    let initial = |tick: u64| json!({ "tick": tick, "expect": "initial" });
    // Call each floor in turn from tick `from`, and look when the car has come.
    let tour = |from: u64, floors: &[i32]| {
        let when = |i: usize| from + i as u64 * TRIP;
        let presses: Vec<Value> =
            floors.iter().enumerate().map(|(i, n)| press(when(i), *n)).collect();
        let checks: Vec<Value> = floors
            .iter()
            .enumerate()
            .flat_map(|(i, n)| {
                let then = when(i + 1) - 2;
                [car_at(then, *n), cart_at(then, *n), still(then)]
            })
            .collect();
        (presses, checks, when(floors.len()) - 2)
    };
    let (tour_presses, mut tour_checks, home) = tour(2, &[1, 2, 0, 2, 1, 0]);
    tour_checks.push(initial(home));
    let (paste_presses, mut paste_checks, pasted_home) = tour(100, &[2, 0]);
    paste_checks.extend([initial(98), still(98), initial(pasted_home)]);

    let cases = json!([
        {
            "name": "nobody calls: nothing moves and nothing is pending",
            "settle": "in-world",
            "checks": [
                { "tick": 200, "expect": "changes", "count": 0 },
                still(200),
                car_at(200, 0),
                cart_at(200, 0)
            ]
        },
        {
            "name": "called to 1, 2, 0, 2, 1, 0: every trip between two floors, cart aboard, and all as it was",
            "settle": "in-world",
            "actions": tour_presses,
            "checks": tour_checks
        },
        {
            "name": "called from 1 and 2 at once: 1 first, then 2",
            "settle": "in-world",
            "actions": [press(2, 2), press(2, 1)],
            "checks": [
                car_at(2 * TRIP, 2),
                cart_at(2 * TRIP, 2),
                still(2 * TRIP)
            ]
        },
        {
            "name": "pasted into a world, with no block updates, it waits for a call and answers it",
            "settle": "quiet",
            "actions": paste_presses,
            "checks": paste_checks
        }
    ]);
    serde_json::to_string_pretty(&cases).unwrap() + "\n"
}

#[test]
fn the_files_in_research_are_this_build() {
    let build = build();
    for (name, want) in [
        ("flagship_elevator.slime", layout_text(&build)),
        ("flagship_elevator.test.json", self_test(&build)),
    ] {
        let have = std::fs::read_to_string(folder().join(name)).unwrap_or_default();
        assert!(have == want, "{name} is out of date: run research/slimestone-cruiser/build.sh");
    }
    let layout = std::fs::read_to_string(folder().join("flagship_elevator.slime")).unwrap();
    assert_eq!(SlimeIr::parse(&layout).unwrap().to_blocks().unwrap(), build);
}

/// Not a test: `build.sh` runs it to write the files. `ELEVATOR_SNBT` names the
/// structure file it then turns into the schematic.
#[test]
#[ignore = "writes files; run by build.sh"]
fn write_the_files() {
    let build = build();
    std::fs::write(folder().join("flagship_elevator.slime"), layout_text(&build)).unwrap();
    std::fs::write(folder().join("flagship_elevator.test.json"), self_test(&build)).unwrap();
    if let Ok(path) = std::env::var("ELEVATOR_SNBT") {
        std::fs::write(path, structure_text(&build, CART)).unwrap();
    }
}
