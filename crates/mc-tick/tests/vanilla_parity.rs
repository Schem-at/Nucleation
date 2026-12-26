//! Small circuits with timings measured in vanilla 26.2.
//!
//! Each test is a plot of the redstone oracle world, cut down to the part that
//! once differed. Ticks count finished game ticks: an action "at 4" happens
//! before tick 4 runs, so its first effects show after four ticks.

use mc_test::eval::build_sim;
use mc_test::spec::SettleMode;
use mc_tick::{Pos, Simulation, StateId};

/// Blocks by position, written as `x y z block [nbt]`, one per line, on a floor
/// of stone.
struct Plot {
    sim: Simulation,
}

/// `dust:ns` is dust pointing north and south; `dust` is a dot.
fn full_name(short: &str) -> String {
    let name = short.split(['[', ':']).next().unwrap();
    let rest = &short[name.len()..];
    if rest.starts_with('[') {
        return format!("minecraft:{short}");
    }
    match name {
        "dust" => {
            let side = |c| if rest.contains(c) { "side" } else { "none" };
            format!(
                "minecraft:redstone_wire[east={},north={},power=0,south={},west={}]",
                side('e'),
                side('n'),
                side('s'),
                side('w')
            )
        }
        "lever" => "minecraft:lever[face=floor,facing=north,powered=false]".into(),
        "lamp" => "minecraft:redstone_lamp[lit=false]".into(),
        "comp" => format!(
            "minecraft:comparator[facing={},mode=compare,powered=false]",
            &rest[1..]
        ),
        _ => format!("minecraft:{short}"),
    }
}

impl Plot {
    fn new(blocks: &str) -> Self {
        Self::with(blocks, "", &[])
    }

    /// `entities` is SNBT; `extra` are blocks an action will place.
    fn with(blocks: &str, entities: &str, extra: &[&str]) -> Self {
        let mut palette = vec!["minecraft:stone".to_string()];
        let mut placed: Vec<([i32; 3], usize, String)> = Vec::new();
        for line in blocks.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let mut words = line.splitn(5, ' ');
            let mut number = || words.next().unwrap().parse::<i32>().unwrap();
            let at = [number(), number(), number()];
            let name = full_name(words.next().unwrap());
            let entry = palette.iter().position(|p| *p == name).unwrap_or_else(|| {
                palette.push(name);
                palette.len() - 1
            });
            placed.push((at, entry, words.next().unwrap_or("").to_string()));
        }
        let size = [0, 1, 2].map(|i| placed.iter().map(|(at, ..)| at[i] + 1).max().unwrap());
        for x in 0..size[0] {
            for z in 0..size[2] {
                if !placed.iter().any(|(at, ..)| *at == [x, 0, z]) {
                    placed.push(([x, 0, z], 0, String::new()));
                }
            }
        }
        let palette: Vec<String> = palette
            .iter()
            .map(|entry| match entry.split_once('[') {
                None => format!("{{Name:\"{entry}\"}}"),
                Some((name, properties)) => {
                    let properties: Vec<String> = properties
                        .trim_end_matches(']')
                        .split(',')
                        .map(|p| p.split_once('=').unwrap())
                        .map(|(key, value)| format!("{key}:\"{value}\""))
                        .collect();
                    format!("{{Name:\"{name}\",Properties:{{{}}}}}", properties.join(","))
                }
            })
            .collect();
        let blocks: Vec<String> = placed
            .iter()
            .map(|(at, entry, nbt)| {
                let nbt = if nbt.is_empty() { String::new() } else { format!(",nbt:{nbt}") };
                format!("{{pos:{at:?},state:{entry}{nbt}}}")
            })
            .collect();
        let text = format!(
            "{{DataVersion:4903,size:{size:?},palette:[{}],blocks:[{}],entities:[{entities}]}}",
            palette.join(","),
            blocks.join(",")
        );
        let structure = mc_tick::structure::Structure::parse(&text)
            .unwrap_or_else(|e| panic!("{e:?} in {text}"));
        let extra: Vec<String> = extra.iter().map(|name| full_name(name)).collect();
        let sim = build_sim(
            &structure,
            Pos::new(0, 0, 0),
            SettleMode::Placement,
            &extra,
            &[],
            Some(4903),
            "vanilla_parity",
        );
        Self { sim }
    }

    /// Finish ticks until `tick` of them have run.
    fn to(&mut self, tick: u64) -> &mut Self {
        assert!(self.sim.tick_count() <= tick, "time runs forwards");
        while self.sim.tick_count() < tick {
            self.sim.step();
        }
        self
    }

    /// Right-click with an empty hand.
    fn click(&mut self, at: [i32; 3]) -> &mut Self {
        self.sim.use_block(pos(at));
        self
    }

    fn place(&mut self, at: [i32; 3], block: &str) -> &mut Self {
        let state = if block == "air" {
            StateId::AIR
        } else {
            self.sim.registry().get(&full_name(block)).expect("listed as extra")
        };
        self.sim.place_block(pos(at), state);
        self
    }

    fn at(&self, at: [i32; 3]) -> &str {
        let state = self.sim.world().get(pos(at));
        self.sim.registry().descriptor(state).unwrap_or("minecraft:air")
    }

    /// The block's name and every property in `want` must match.
    #[track_caller]
    fn is(&mut self, at: [i32; 3], want: &str) -> &mut Self {
        let got = self.at(at);
        let (name, properties) = want.split_once('[').unwrap_or((want, "]"));
        let ok = got.split('[').next() == Some(&format!("minecraft:{name}"))
            && properties
                .trim_end_matches(']')
                .split(',')
                .filter(|p| !p.is_empty())
                .all(|p| got.trim_end_matches(']').split(['[', ',']).any(|g| g == p));
        assert!(ok, "after tick {}: {at:?} is {got}, not {want}", self.sim.tick_count());
        self
    }
}

fn pos([x, y, z]: [i32; 3]) -> Pos {
    Pos::new(x, y, z)
}

#[test]
fn a_click_turns_lone_dust_into_a_dot_and_back() {
    let mut plot = Plot::new(
        "2 0 1 redstone_block
         1 1 1 redstone_lamp[lit=true]
         2 1 1 redstone_wire[east=side,north=side,power=15,south=side,west=side]
         3 1 1 redstone_lamp[lit=true]",
    );
    plot.to(2).click([2, 1, 1]).to(3).is(
        [2, 1, 1],
        "redstone_wire[east=none,north=none,power=15,south=none,west=none]",
    );
    // Lamps go out four ticks after they lose power.
    plot.to(5).is([1, 1, 1], "redstone_lamp[lit=true]");
    plot.to(6).is([1, 1, 1], "redstone_lamp[lit=false]");
    plot.to(12).click([2, 1, 1]).to(13);
    plot.is([1, 1, 1], "redstone_lamp[lit=true]").is([3, 1, 1], "redstone_lamp[lit=true]");
}

#[test]
fn dust_placed_beside_live_dust_is_powered_at_once_and_unbends_when_dug() {
    let mut plot = Plot::with(
        "0 1 2 lever
         1 1 2 dust:ew
         2 1 2 dust:ew
         3 1 2 lamp",
        "",
        &["dust"],
    );
    plot.to(2).click([0, 1, 2]).to(3).is([3, 1, 2], "redstone_lamp[lit=true]");
    plot.to(6).place([2, 1, 1], "dust").to(7);
    plot.is([2, 1, 1], "redstone_wire[power=13]");
    plot.to(10).is([3, 1, 2], "redstone_lamp[lit=false]");
    plot.to(16).place([2, 1, 1], "air").to(17).is([3, 1, 2], "redstone_lamp[lit=true]");
}

#[test]
fn wooden_doors_trapdoors_and_gates_open_by_hand_and_iron_ones_do_not() {
    let mut plot = Plot::new(
        "1 1 1 oak_fence_gate[facing=south,in_wall=false,open=false,powered=false]
         3 1 1 oak_trapdoor[facing=north,half=top,open=false,powered=false,waterlogged=false]
         5 1 1 iron_trapdoor[facing=north,half=top,open=false,powered=false,waterlogged=false]
         7 1 1 oak_door[facing=north,half=lower,hinge=left,open=false,powered=false]
         7 2 1 oak_door[facing=north,half=upper,hinge=left,open=false,powered=false]",
    );
    for x in [1, 3, 5, 7] {
        plot.click([x, 1, 1]);
    }
    plot.to(1);
    plot.is([1, 1, 1], "oak_fence_gate[open=true,powered=false]")
        .is([3, 1, 1], "oak_trapdoor[open=true]")
        .is([5, 1, 1], "iron_trapdoor[open=false]")
        .is([7, 1, 1], "oak_door[half=lower,open=true]")
        .is([7, 2, 1], "oak_door[half=upper,open=true]");
    // Either half of a door answers.
    plot.click([7, 2, 1]).to(2);
    plot.is([7, 1, 1], "oak_door[open=false]").is([7, 2, 1], "oak_door[open=false]");
}

#[test]
fn breaking_a_powered_block_lets_go_of_what_it_powered() {
    // The lever powers the stone it hangs on, the stone powers the lamp.
    let mut plot = Plot::new(
        "0 1 0 lever[face=wall,facing=west,powered=true]
         1 1 0 stone
         2 1 0 redstone_lamp[lit=true]",
    );
    plot.to(1).place([0, 1, 0], "air").to(4).is([2, 1, 0], "redstone_lamp[lit=true]");
    plot.to(5).is([2, 1, 0], "redstone_lamp[lit=false]");
}

#[test]
fn a_subtraction_clock_never_settles() {
    let mut plot = Plot::new(
        "0 1 1 lever
         1 1 1 comparator[facing=west,mode=subtract,powered=false]
         2 1 1 dust:sw
         1 1 2 dust:ne
         2 1 2 dust:nw",
    );
    plot.to(4).click([0, 1, 1]);
    for (tick, power) in [(6, 15), (8, 2), (10, 15), (30, 15), (32, 2)] {
        plot.to(tick).is([2, 1, 1], &format!("redstone_wire[power={power}]"));
    }
}

#[test]
fn a_burnt_out_torch_tries_again_after_160_ticks() {
    let mut plot = Plot::new(
        "0 1 1 lever[face=wall,facing=west,powered=false]
         1 1 1 stone
         2 1 1 redstone_wall_torch[facing=east,lit=true]
         3 1 1 dust:ew",
    );
    for press in 0..20 {
        plot.to(2 + 3 * press).click([0, 1, 1]);
    }
    plot.to(80).is([2, 1, 1], "redstone_wall_torch[lit=false]");
    plot.to(259).is([2, 1, 1], "redstone_wall_torch[lit=true]");
}

#[test]
fn a_wind_charge_of_any_speed_ends_its_tick() {
    for speed in [1.0e4, 1.0e9, 1.0e300, f64::MAX, f64::INFINITY, f64::NAN] {
        for direction in [[1.0, 0.0, 0.0], [1.0, -1.0, 1.0], [-1.0, 1.0, 0.5]] {
            let mut plot = Plot::new("0 1 0 lever\n6 1 6 stone");
            let velocity = direction.map(|d: f64| if d == 0.0 { 0.0 } else { d * speed });
            let start = [3.5, 2.5, 3.5];
            plot.sim.spawn_wind_charge("minecraft:wind_charge", start, velocity, None);
            plot.sim.spawn_arrow(start, velocity, None);
            plot.sim.spawn_minecart("minecraft:minecart".into(), start, velocity);
            plot.sim.spawn_item(("minecraft:stone".into(), 1), start, velocity, 10);
            plot.to(5);
        }
    }
}

#[test]
fn a_fast_wind_charge_still_hits_what_is_in_its_way() {
    for speed in [3.0, 1.0e6] {
        let mut plot = Plot::new("4 1 1 lever\n5 1 1 stone");
        let velocity = [speed, 0.0, 0.0];
        plot.sim.spawn_wind_charge("minecraft:wind_charge", [1.5, 1.5, 1.5], velocity, None);
        plot.to(3).is([4, 1, 1], "lever[powered=true]");
    }
}
