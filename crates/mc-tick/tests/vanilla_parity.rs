//! Small circuits with timings measured in vanilla 26.2.
//!
//! Each test is a plot of the redstone oracle world, cut down to the part that
//! once differed. Ticks count finished game ticks: an action "at 4" happens
//! before tick 4 runs, so its first effects show after four ticks.

use mc_test::eval::build_sim;
use mc_test::spec::SettleMode;
use mc_tick::{Inventory, ItemStack, Pos, Simulation, StateId};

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
        Self::settled(blocks, entities, extra, SettleMode::Placement)
    }

    fn settled(blocks: &str, entities: &str, extra: &[&str], settle: SettleMode) -> Self {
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
            settle,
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

    /// Rewrite one container slot, as the oracle world does by command.
    fn put(&mut self, at: [i32; 3], slot: u8, item: &str, count: u8) -> &mut Self {
        let block = self.at(at).split('[').next().unwrap();
        let slots = mc_tick::vanilla::container_slots(block).expect("a container");
        let held = self.sim.inventory(pos(at)).cloned();
        let mut inventory = held.unwrap_or_else(|| Inventory::empty(slots));
        inventory.stacks.retain(|stack| stack.slot != slot);
        if count > 0 {
            inventory.stacks.push(ItemStack {
                slot,
                id: format!("minecraft:{item}"),
                count,
                contents: None,
            });
        }
        self.sim.set_inventory(pos(at), inventory);
        self.sim.notify_comparator_output_changed(pos(at));
        self
    }

    /// `(slot, item, count)` of everything in a container, by slot.
    fn items(&self, at: [i32; 3]) -> Vec<(u8, String, u8)> {
        let stacks = self.sim.inventory(pos(at)).map_or(&[][..], |held| &held.stacks);
        let mut items: Vec<_> = stacks.iter().map(|s| (s.slot, s.id.clone(), s.count)).collect();
        items.sort();
        items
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

const COMPARATOR: &str = "comparator[facing=north,mode=compare,powered=false]";

#[test]
fn comparators_read_levels_kept_in_the_block_state() {
    let sources = [
        ("cake[bites=3]", 8),
        ("cake[bites=0]", 14),
        ("respawn_anchor[charges=2]", 7),
        ("beehive[facing=north,honey_level=3]", 3),
        ("end_portal_frame[eye=true,facing=north]", 15),
        ("end_portal_frame[eye=false,facing=north]", 0),
    ];
    for (source, power) in sources {
        let mut plot = Plot::with(
            &format!("0 1 1 {COMPARATOR}\n0 1 2 dust:ns"),
            "",
            &[source],
        );
        plot.to(1).place([0, 1, 0], source).to(5);
        plot.is([0, 1, 2], &format!("redstone_wire[power={power}]"));
    }
}

#[test]
fn a_lectern_reads_how_far_its_book_is_open() {
    for (pages, open, power) in [(15, 0, 1), (15, 7, 8), (15, 14, 15), (5, 2, 8), (1, 0, 15)] {
        let pages = vec!["{raw:\".\"}"; pages].join(",");
        let mut plot = Plot::with(
            &format!(
                "0 1 0 lectern[facing=north,has_book=true,powered=false] \
                 {{Page:{open},Book:{{id:\"minecraft:writable_book\",count:1,components:\
                 {{\"minecraft:writable_book_content\":{{pages:[{pages}]}}}}}}}}
                 0 1 1 {COMPARATOR}
                 0 1 2 dust:ns"
            ),
            "",
            &["stone"],
        );
        plot.to(4).place([1, 1, 1], "stone").to(8);
        plot.is([0, 1, 2], &format!("redstone_wire[power={power}]"));
    }
}

const SHELF: &str = "chiseled_bookshelf[facing=north,slot_0_occupied=false,slot_1_occupied=false,\
     slot_2_occupied=false,slot_3_occupied=false,slot_4_occupied=false,slot_5_occupied=false]";

#[test]
fn a_chiseled_bookshelf_reads_the_slot_last_touched() {
    let mut plot = Plot::new(&format!(
        "0 1 0 {SHELF} {{Items:[]}}
         0 1 1 {COMPARATOR}
         0 1 2 dust:ns"
    ));
    let touches = [(4, 0, 1, 1), (10, 3, 1, 4), (16, 5, 1, 6), (22, 0, 0, 1)];
    for (tick, slot, count, power) in touches {
        plot.to(tick).put([0, 1, 0], slot, "book", count).to(tick + 4);
        plot.is([0, 1, 2], &format!("redstone_wire[power={power}]"));
        let full = format!("chiseled_bookshelf[slot_{slot}_occupied={}]", count > 0);
        plot.is([0, 1, 0], &full);
    }
}

#[test]
fn a_hopper_shelves_books_one_to_a_slot_and_nothing_else() {
    let mut plot = Plot::new(&format!(
        "0 1 0 {SHELF}
         0 2 0 hopper[enabled=true,facing=down] \
         {{Items:[{{Slot:0b,id:\"minecraft:stone\",count:1}},{{Slot:1b,id:\"minecraft:book\",count:2}}]}}"
    ));
    plot.to(20);
    plot.is([0, 1, 0], "chiseled_bookshelf[slot_0_occupied=true,slot_1_occupied=true]");
    assert_eq!(plot.items([0, 2, 0]), [(0, "minecraft:stone".into(), 1)]);
}

#[test]
fn hoppers_load_a_furnace_by_side_and_it_smelts() {
    let mut plot = Plot::new(
        "1 1 0 furnace[facing=south,lit=false]
         1 2 0 hopper[enabled=true,facing=down]
         0 1 0 hopper[enabled=true,facing=east]
         1 0 0 hopper[enabled=true,facing=down]",
    );
    plot.to(4).put([1, 2, 0], 0, "sand", 1).put([0, 1, 0], 0, "coal", 1).to(5);
    let furnace = [1, 1, 0];
    let (sand, coal) = ("minecraft:sand".to_string(), "minecraft:coal".to_string());
    assert_eq!(plot.items(furnace), [(0, sand.clone(), 1), (1, coal, 1)]);
    plot.is(furnace, "furnace[lit=false]").to(6);
    assert_eq!(plot.items(furnace), [(0, sand.clone(), 1)], "the coal is burning");
    plot.is(furnace, "furnace[lit=true]").to(204);
    assert_eq!(plot.items(furnace), [(0, sand, 1)]);
    // Glass after 200 lit ticks, into the hopper below; the fire outlasts it.
    plot.to(206);
    assert_eq!(plot.items(furnace), []);
    assert_eq!(plot.items([1, 0, 0]), [(0, "minecraft:glass".into(), 1)]);
    plot.to(1605).is(furnace, "furnace[lit=true]");
    plot.to(1606).is(furnace, "furnace[lit=false]");
}

#[test]
fn a_crafter_makes_planks_and_shows_it_for_five_ticks() {
    let mut plot = Plot::new(
        "0 1 0 lever
         1 1 0 crafter[crafting=false,orientation=east_up,triggered=false] \
         {Items:[{Slot:0b,id:\"minecraft:oak_log\",count:2}]}
         2 1 0 barrel[facing=up,open=false]",
    );
    plot.to(4).click([0, 1, 0]).to(7).is([1, 1, 0], "crafter[crafting=false,triggered=true]");
    plot.to(8).is([1, 1, 0], "crafter[crafting=true]");
    assert_eq!(plot.items([1, 1, 0]), [(0, "minecraft:oak_log".into(), 1)]);
    assert_eq!(plot.items([2, 1, 0]), [(0, "minecraft:oak_planks".into(), 4)]);
    plot.to(12).is([1, 1, 0], "crafter[crafting=true]");
    plot.to(13).is([1, 1, 0], "crafter[crafting=false,triggered=true]");
}

#[test]
fn a_piston_head_and_its_base_go_together() {
    let mut plot = Plot::new(
        "0 1 0 lever\n0 1 1 piston[extended=false,facing=east]\n\
         2 1 0 lever\n2 1 1 sticky_piston[extended=false,facing=east]",
    );
    plot.to(2).click([0, 1, 0]).click([2, 1, 0]).to(8);
    plot.is([1, 1, 1], "piston_head[facing=east]");
    plot.is([3, 1, 1], "piston_head[facing=east,type=sticky]");
    plot.place([1, 1, 1], "air").place([2, 1, 1], "air");
    plot.is([0, 1, 1], "air").is([3, 1, 1], "air");
}

#[test]
fn dust_pops_when_a_piston_moves_its_floor() {
    let mut plot = Plot::new(
        "0 1 1 lever\n1 1 1 piston[extended=false,facing=east]\n2 1 1 stone\n3 1 1 glass
         2 2 1 dust:ew\n3 2 1 dust:ew\n1 2 1 lever\n4 2 1 lamp",
    );
    plot.to(2).click([1, 2, 1]).to(6).is([4, 2, 1], "redstone_lamp[lit=true]");
    plot.click([0, 1, 1]).to(7).is([2, 2, 1], "air").is([3, 2, 1], "air");
    plot.to(12).is([4, 2, 1], "redstone_lamp[lit=false]");
    let dropped = plot.sim.item_entities().iter().filter(|e| e.item.0 == "minecraft:redstone");
    assert_eq!(dropped.count(), 2);
}

#[test]
fn sand_and_gravel_fall_and_land_as_blocks() {
    for block in ["sand", "gravel", "white_concrete_powder"] {
        let mut plot = Plot::with("0 4 0 stone\n0 5 0 BLOCK\n0 6 0 BLOCK".replace("BLOCK", block).as_str(), "", &[]);
        plot.to(4).place([0, 4, 0], "air").to(5).is([0, 5, 0], block);
        plot.to(6).is([0, 5, 0], "air").is([0, 6, 0], block);
        plot.to(8).is([0, 6, 0], "air");
        plot.to(19).is([0, 1, 0], "air").to(20).is([0, 1, 0], block);
        plot.to(22).is([0, 2, 0], block);
    }
}

#[test]
fn sand_breaks_on_what_it_cannot_replace() {
    for (landing, ends) in [
        ("torch", "torch"),
        ("smooth_stone_slab[type=bottom,waterlogged=false]", "smooth_stone_slab"),
        ("short_grass", "sand"),
    ] {
        let mut plot = Plot::new(&format!("0 1 0 {landing}\n0 4 0 stone\n0 5 0 sand"));
        plot.to(4).place([0, 4, 0], "air").to(30).is([0, 1, 0], ends).is([0, 2, 0], "air");
        let dropped = plot.sim.item_entities().iter().filter(|e| e.item.0 == "minecraft:sand");
        assert_eq!(dropped.count(), usize::from(ends != "sand"), "{landing}");
    }
}

#[test]
fn sand_with_no_ground_in_the_build_stays_put() {
    let mut plot = Plot::new("0 0 0 air\n0 1 0 stone\n0 2 0 sand");
    plot.to(4).place([0, 1, 0], "air").to(20).is([0, 2, 0], "sand");
}

#[test]
fn powder_sets_in_and_beside_water() {
    let mut falls = Plot::new(
        "0 1 1 stone\n1 1 0 stone\n2 1 1 stone\n1 1 2 stone\n1 1 1 water[level=0]\n\
         1 3 1 stone\n1 4 1 red_concrete_powder",
    );
    falls.to(4).place([1, 3, 1], "air").to(24).is([1, 1, 1], "red_concrete");
    let water = ["water[level=0]"];
    let mut touched = Plot::with("1 1 1 red_concrete_powder\n2 1 1 sand", "", &water);
    touched.to(4).place([1, 2, 1], "water[level=0]").is([1, 1, 1], "red_concrete");
    touched.place([2, 2, 1], "water[level=0]").to(8).is([2, 1, 1], "sand");
}

#[test]
fn scaffolding_out_of_reach_falls_and_stands_again() {
    let mut plot = Plot::with(
        "0 1 0 scaffolding[bottom=false,distance=0,waterlogged=false]\n3 1 0 air",
        "",
        &["scaffolding[bottom=true,distance=7,waterlogged=false]"],
    );
    let far = [3, 4, 0];
    plot.to(4).place(far, "scaffolding[bottom=true,distance=7,waterlogged=false]");
    plot.to(5).is(far, "air");
    plot.to(30).is([3, 1, 0], "scaffolding[bottom=false,distance=0]");
}

#[test]
fn a_cart_with_a_container_rolls_further_the_emptier_it_is() {
    let rolled = |kind: &str, items: &str| {
        let rails = (0..40).map(|x| format!("{x} 1 0 rail[shape=east_west]\n")).collect::<String>();
        let cart = format!(
            "{{pos:[0.5,1.0625,0.5],blockPos:[0,1,0],nbt:{{id:\"minecraft:{kind}\",\
             Motion:[0.3,0.0,0.0],Items:[{items}]}}}}"
        );
        let mut plot = Plot::with(&rails, &cart, &[]);
        plot.to(2);
        let speed = |plot: &Plot| plot.sim.minecarts()[0].vel[0];
        let before = speed(&plot);
        plot.to(3);
        speed(&plot) / before
    };
    let full = (0..27)
        .map(|slot| format!("{{Slot:{slot}b,id:\"minecraft:stone\",count:64}}"))
        .collect::<Vec<_>>()
        .join(",");
    for (kind, items, keep) in [
        ("minecart", "", 0.96),
        ("chest_minecart", "", 0.995),
        ("chest_minecart", "{Slot:0b,id:\"minecraft:stone\",count:1}", 0.994),
        ("chest_minecart", &full, 0.98),
    ] {
        let kept = rolled(kind, items);
        assert!((kept - keep).abs() < 1e-6, "{kind} kept {kept}, not {keep}");
    }
}

#[test]
fn a_live_activator_rail_locks_a_hopper_cart() {
    let mut plot = Plot::with(
        "0 1 0 activator_rail[powered=true,shape=north_south]
         1 1 0 lever[face=floor,facing=north,powered=true]
         0 2 0 barrel[facing=up,open=false] {Items:[{Slot:0b,id:\"minecraft:stone\",count:9}]}",
        "{pos:[0.5,1.0625,0.5],blockPos:[0,1,0],nbt:{id:\"minecraft:hopper_minecart\"}}",
        &[],
    );
    let left = |plot: &Plot| plot.items([0, 2, 0])[0].2;
    plot.to(6);
    assert_eq!(left(&plot), 9);
    plot.click([1, 1, 0]).to(9);
    assert_eq!(left(&plot), 6);
    plot.click([1, 1, 0]).to(14);
    assert_eq!(left(&plot), 6);
}

#[test]
fn a_rail_switch_turns_with_its_power() {
    let mut plot = Plot::new(
        "2 1 0 lever\n1 1 1 rail[shape=east_west]\n2 1 1 rail[shape=south_east]\n\
         3 1 1 rail[shape=east_west]\n2 1 2 rail[shape=north_south]\n2 1 3 rail[shape=north_south]",
    );
    plot.to(4).is([2, 1, 1], "rail[shape=south_east]");
    plot.click([2, 1, 0]).is([2, 1, 1], "rail[shape=south_west]");
    plot.to(8).click([2, 1, 0]).is([2, 1, 1], "rail[shape=south_east]");
}

#[test]
fn a_dispenser_sets_a_cart_on_the_rail_in_front() {
    let mut plot = Plot::new(
        "0 1 0 lever\n\
         1 1 0 dispenser[facing=east,triggered=false] {Items:[{Slot:4b,id:\"minecraft:minecart\",count:1}]}\n\
         2 1 0 detector_rail[powered=false,shape=east_west]",
    );
    plot.to(4).click([0, 1, 0]).to(7);
    assert!(plot.sim.minecarts().is_empty());
    plot.to(8).is([2, 1, 0], "detector_rail[powered=true]");
    assert_eq!(plot.sim.minecarts()[0].pos, [2.625, 1.0625, 0.5]);
    assert_eq!(plot.items([1, 1, 0]), []);
}

/// A walled channel along x at z = 1 with a source at x = 1.
fn channel(cells: &str) -> String {
    let walls: String = (0..8)
        .flat_map(|x| [format!("{x} 1 0 stone\n"), format!("{x} 1 2 stone\n")])
        .collect();
    format!("{walls}0 1 1 stone\n1 1 1 water[level=0]\n7 1 1 stone\n{cells}")
}

#[test]
fn water_washes_redstone_off_the_floor() {
    let mut plot = Plot::new(&channel(
        "2 1 1 stone\n3 1 1 dust\n4 1 1 repeater[delay=1,facing=east,locked=false,powered=false]\n\
         5 1 1 redstone_torch[lit=true]\n6 1 1 lever",
    ));
    // The stream takes one cell every five ticks.
    plot.to(6).place([2, 1, 1], "air");
    plot.to(15).is([2, 1, 1], "water[level=1]").is([3, 1, 1], "redstone_wire");
    plot.to(16).is([3, 1, 1], "water[level=2]").is([4, 1, 1], "repeater");
    plot.to(21).is([4, 1, 1], "water[level=3]").is([5, 1, 1], "redstone_torch");
    plot.to(26).is([5, 1, 1], "water[level=4]").is([6, 1, 1], "lever");
    plot.to(31).is([6, 1, 1], "water[level=5]");
    let mut dropped: Vec<_> =
        plot.sim.item_entities().iter().map(|item| item.item.0.clone()).collect();
    dropped.sort();
    assert_eq!(
        dropped,
        ["lever", "redstone", "redstone_torch", "repeater"].map(|i| format!("minecraft:{i}"))
    );
}

#[test]
fn a_stream_without_its_source_weakens_step_by_step() {
    let mut plot = Plot::new(&channel("2 1 1 stone"));
    plot.to(4).place([2, 1, 1], "air").to(40).place([1, 1, 1], "air");
    // The level in each cell, `.` for none, after each step of five ticks.
    let mut seen = Vec::new();
    for tick in (44..81).step_by(5) {
        plot.to(tick + 1);
        let levels: String = (1..7)
            .map(|x| match plot.at([x, 1, 1]).split_once("level=") {
                Some((_, level)) => level.trim_end_matches(']').to_string(),
                None => ".".to_string(),
            })
            .collect();
        seen.push(levels);
    }
    assert_eq!(seen, ["432345", "434345", "454545", "656565", "676767", ".7.7..", "......", "......"]);
}

#[test]
fn an_item_in_a_tripwire_works_both_hooks_until_the_string_is_cut() {
    let mut plot = Plot::with(
        "0 1 0 stone\n1 1 0 tripwire_hook[attached=true,facing=east,powered=false]\n\
         2 1 0 tripwire[attached=true,disarmed=false,east=true,north=false,powered=false,south=false,west=true]\n\
         3 1 0 tripwire[attached=true,disarmed=false,east=true,north=false,powered=false,south=false,west=true]\n\
         4 1 0 tripwire[attached=true,disarmed=false,east=true,north=false,powered=false,south=false,west=true]\n\
         5 1 0 tripwire_hook[attached=true,facing=west,powered=false]\n6 1 0 stone\n7 1 0 lamp",
        "{pos:[3.5,1.0,0.5],blockPos:[3,1,0],nbt:{id:\"minecraft:item\",\
         Item:{id:\"minecraft:stone\",count:1}}}",
        &[],
    );
    plot.to(3).is([3, 1, 0], "tripwire[powered=true]");
    for hook in [[1, 1, 0], [5, 1, 0]] {
        plot.is(hook, "tripwire_hook[attached=true,powered=true]");
    }
    // A hook powers the block it hangs on.
    plot.is([7, 1, 0], "redstone_lamp[lit=true]").to(40);
    plot.place([3, 1, 0], "air").is([2, 1, 0], "tripwire[attached=true,east=false]");
    plot.is([5, 1, 0], "tripwire_hook[powered=true]");
    // The hooks let go ten ticks later.
    plot.to(52);
    for hook in [[1, 1, 0], [5, 1, 0]] {
        plot.is(hook, "tripwire_hook[attached=false,powered=false]");
    }
    plot.is([4, 1, 0], "tripwire[attached=false,west=false]");
    plot.to(56).is([7, 1, 0], "redstone_lamp[lit=false]");
}

const SENSOR: &str = "sculk_sensor[power=0,sculk_sensor_phase=inactive,waterlogged=false]";

#[test]
fn a_sculk_sensor_hears_a_lever_a_block_a_tick() {
    let mut plot = Plot::new(&format!("0 1 0 lever\n4 1 0 {SENSOR}\n5 1 0 comp:west\n6 1 0 dust"));
    plot.to(4).click([0, 1, 0]);
    plot.to(7).is([4, 1, 0], "sculk_sensor[sculk_sensor_phase=inactive]");
    plot.to(8).is([4, 1, 0], "sculk_sensor[power=8,sculk_sensor_phase=active]");
    // On is frequency 10 and off is 9; the sensor is deaf until it has cooled.
    plot.to(10).is([6, 1, 0], "redstone_wire[power=10]").click([0, 1, 0]);
    plot.to(37).is([4, 1, 0], "sculk_sensor[power=8]");
    plot.to(38).is([4, 1, 0], "sculk_sensor[power=0,sculk_sensor_phase=cooldown]");
    plot.to(47).is([4, 1, 0], "sculk_sensor[sculk_sensor_phase=cooldown]");
    plot.to(48).is([4, 1, 0], "sculk_sensor[sculk_sensor_phase=inactive]");
    plot.to(60).click([0, 1, 0]).to(110).click([0, 1, 0]);
    plot.to(116).is([6, 1, 0], "redstone_wire[power=9]");
}

#[test]
fn a_calibrated_sensor_hears_only_what_it_is_tuned_to() {
    let mut plot = Plot::with(
        "0 1 1 lever\n2 1 0 composter[level=8]\n3 1 0 comp:west\n\
         4 1 0 calibrated_sculk_sensor[facing=east,power=0,sculk_sensor_phase=inactive,waterlogged=false]\n\
         5 1 0 dust",
        "",
        &["cake[bites=2]"],
    );
    plot.to(6).click([0, 1, 1]);
    plot.to(30).is([4, 1, 0], "calibrated_sculk_sensor[sculk_sensor_phase=inactive]");
    plot.click([0, 1, 1]).place([2, 1, 0], "cake[bites=2]").to(40).click([0, 1, 1]);
    // The square root of 17 blocks away, out of 16.
    plot.to(44).is([4, 1, 0], "calibrated_sculk_sensor[power=12,sculk_sensor_phase=active]");
    plot.is([5, 1, 0], "redstone_wire[power=12]");
    plot.to(54).is([4, 1, 0], "calibrated_sculk_sensor[sculk_sensor_phase=cooldown]");
}

#[test]
fn wool_in_the_way_keeps_a_vibration_from_a_sensor() {
    let mut plot = Plot::new(&format!("0 1 0 lever\n2 1 0 white_wool\n4 1 0 {SENSOR}"));
    plot.to(4).click([0, 1, 0]);
    plot.to(20).is([4, 1, 0], "sculk_sensor[sculk_sensor_phase=inactive]");
    plot.place([2, 1, 0], "air").to(30).click([0, 1, 0]);
    plot.to(34).is([4, 1, 0], "sculk_sensor[sculk_sensor_phase=active]");
}

#[test]
fn sculk_sensors_hear_pistons_and_doors() {
    for (heard, frequency) in [
        ("piston[extended=false,facing=up]", 10),
        ("oak_trapdoor[facing=north,half=bottom,open=false,powered=false,waterlogged=false]", 10),
        ("iron_trapdoor[facing=north,half=bottom,open=false,powered=false,waterlogged=false]", 10),
    ] {
        // Out of earshot itself, the lever works the block through dust.
        let line: String = (1..10).map(|x| format!("{x} 1 0 dust\n")).collect();
        let mut plot = Plot::new(&format!(
            "0 1 0 lever\n{line}10 1 0 {heard}\n12 1 0 {SENSOR}\n13 1 0 comp:west\n14 1 0 dust"
        ));
        plot.to(4).click([0, 1, 0]).to(14);
        plot.is([12, 1, 0], "sculk_sensor[power=12,sculk_sensor_phase=active]");
        plot.is([14, 1, 0], &format!("redstone_wire[power={frequency}]"));
    }
}

/// Four stacks, one activation each: `getRandomSlot` draws `nextInt(n)` per
/// occupied slot. The first order is also the one the oracle world recorded.
#[test]
fn a_seeded_dropper_picks_slots_in_javas_order() {
    // Computed with `java.util.Random`.
    for (seed, order) in [(12345, [2, 1, 3, 0]), (7, [3, 1, 0, 2])] {
        let mut plot = Plot::new(
            "0 1 0 lever
             1 1 0 dropper[facing=east,triggered=false]
             2 1 0 barrel[facing=north,open=false]",
        );
        let names = ["iron_ingot", "gold_ingot", "diamond", "emerald"];
        for (slot, name) in names.iter().enumerate() {
            plot.put([1, 1, 0], slot as u8, name, 1);
        }
        plot.sim.set_rng_seed(seed);
        for (shot, slot) in order.into_iter().enumerate() {
            let at = 2 + 12 * shot as u64;
            plot.to(at).click([0, 1, 0]).to(at + 3);
            assert_eq!(plot.items([2, 1, 0]).len(), shot, "seed {seed}: early");
            plot.to(at + 4);
            let (into, got, _) = plot.items([2, 1, 0]).pop().unwrap();
            assert_eq!((into, &*got), (shot as u8, &*format!("minecraft:{}", names[slot])));
            plot.to(at + 6).click([0, 1, 0]);
        }
    }
}

/// `DefaultDispenseItemBehavior.spawnItem` after the slot draw: one double for
/// the speed, then two for each axis. The oracle world's vanilla shows the same
/// throws to three decimals; these are every bit of them.
#[test]
fn a_seeded_dispenser_throws_as_java_does() {
    let thrown = || {
        let mut plot = Plot::new(
            "0 1 2 lever\n1 1 2 dispenser[facing=east,triggered=false]\n9 0 4 stone",
        );
        plot.put([1, 1, 2], 0, "iron_ingot", 2).put([1, 1, 2], 1, "gold_ingot", 2);
        plot.sim.set_rng_seed(42);
        let mut seen = Vec::new();
        for at in [2, 14] {
            plot.to(at).click([0, 1, 2]).to(at + 4);
            let item = plot.sim.item_entities().last().unwrap();
            seen.push((item.item.0.clone(), item.pos.map(f64::to_bits)));
            plot.to(at + 6).click([0, 1, 2]);
        }
        plot.to(45);
        (seen, plot.sim.checkpoint())
    };
    let (seen, end) = thrown();
    // Where Java's draws put each item after its first tick.
    let java = [
        ("minecraft:gold_ingot", [2.471592915549932, 1.4791673932644065, 2.5096165466469182]),
        ("minecraft:iron_ingot", [2.5281986045839657, 1.5413065674573152, 2.4568997478299908]),
    ];
    for ((id, at), (want_id, want)) in seen.iter().zip(java) {
        assert_eq!(id, want_id);
        assert_eq!(at.map(f64::from_bits), want);
    }
    assert!(thrown().1 == end, "the same seed plays out the same way");
}

/// `PrimedTnt`'s constructor: one `nextDouble` for the direction of a 0.02
/// sideways nudge, and 0.2 up. Two blocks lit in turn show it draws just once.
#[test]
fn seeded_tnt_hops_as_java_does() {
    // Sideways velocities computed with `java.util.Random` and `Math.sin/cos`.
    for (seed, hops) in [
        (0, [[0.019857169889349057, 0.002385959761925832], [-0.019964653821068924, -0.0011885275785096675]]),
        (42, [[0.01980159945639269, 0.0028100994588428243], [0.01826529052516097, 0.008147340795097798]]),
        (12345, [[-0.015264847372195356, 0.012922245729886912], [0.008173725696828952, -0.018253498520365844]]),
    ] {
        let mut plot = Plot::new(
            "0 1 0 lever\n1 1 0 tnt[unstable=false]\n5 1 0 tnt[unstable=false]\n6 1 0 lever",
        );
        plot.sim.set_rng_seed(seed);
        for (i, (lever, x)) in [(0, 1.5), (6, 5.5)].into_iter().enumerate() {
            plot.to(i as u64).click([lever, 1, 0]).to(i as u64 + 1);
            let tnt = &plot.sim.primed_tnts()[i];
            let want = [x + hops[i][0], 1.0 + f64::from(0.2_f32) - 0.04, 0.5 + hops[i][1]];
            for axis in 0..3 {
                // `sin` may round its last bit differently from one libm to the next.
                assert!((tnt.pos[axis] - want[axis]).abs() < 1e-15, "{seed}: {:?} not {want:?}", tnt.pos);
            }
        }
    }
}

#[test]
fn unseeded_tnt_hops_straight_up() {
    let mut plot = Plot::new("0 1 0 lever\n1 1 0 tnt[unstable=false]");
    plot.click([0, 1, 0]).to(1);
    let tnt = &plot.sim.primed_tnts()[0];
    assert_eq!(tnt.pos, [1.5, 1.0 + (f64::from(0.2_f32) - 0.04), 0.5]);
}

/// Recorded in the oracle world: lit at 4, the glass goes in tick 83. The fuse
/// burns in the tick that lights it, so that is the 80th.
#[test]
fn lit_tnt_burns_for_eighty_ticks() {
    let mut plot = Plot::new("0 1 0 lever\n1 1 0 tnt[unstable=false]\n2 1 0 glass");
    plot.to(4).click([0, 1, 0]);
    plot.is([1, 1, 0], "air");
    for burnt in 1..80 {
        plot.to(4 + burnt).is([2, 1, 0], "glass");
        let fuses: Vec<i32> = plot.sim.primed_tnts().iter().map(|tnt| tnt.fuse).collect();
        assert_eq!(fuses, [80 - burnt as i32], "{burnt} ticks after lighting");
    }
    plot.to(84).is([2, 1, 0], "air");
    assert!(plot.sim.primed_tnts().iter().all(|tnt| tnt.removed));
}

/// Recorded in the oracle world: the cart starts tick 17 on the activator rail
/// and the glass goes in tick 97. The tick that primes a cart does not burn its
/// fuse, or it would go in tick 96.
#[test]
fn a_tnt_cart_goes_off_eighty_ticks_after_the_rail_primes_it() {
    let mut plot = Plot::new(
        "0 1 1 lever
         1 1 1 dispenser[facing=east,triggered=false]
         2 0 1 redstone_block
         2 1 1 powered_rail[powered=true,shape=east_west]
         3 1 1 rail[shape=east_west]
         4 0 1 redstone_block
         4 1 1 activator_rail[powered=true,shape=east_west]
         5 1 1 rail[shape=south_west]
         5 1 2 rail[shape=north_south]
         5 1 3 powered_rail[powered=false,shape=north_south]
         5 1 4 obsidian
         5 2 3 glass",
    );
    plot.put([1, 1, 1], 4, "tnt_minecart", 1);
    plot.to(4).click([0, 1, 1]).to(17);
    let cart = &plot.sim.minecarts()[0];
    assert!((cart.pos[0] - 4.172).abs() < 5e-4, "{:?}", cart.pos);
    assert_eq!(cart.fuse, None);
    plot.to(18);
    assert!(plot.sim.minecarts()[0].fuse.is_some());
    plot.to(97).is([5, 2, 3], "glass");
    assert!(!plot.sim.minecarts()[0].removed);
    plot.to(98).is([5, 2, 3], "air").is([5, 1, 3], "powered_rail");
}

/// `activateMinecart` only primes an unlit cart, and nothing puts one out.
#[test]
fn a_primed_tnt_cart_keeps_its_fuse() {
    let cart = "{pos:[0.5,1.0625,0.5],blockPos:[0,1,0],nbt:{id:\"minecraft:tnt_minecart\"}}";
    for unpower_at in [None, Some(30)] {
        let mut plot = Plot::with(
            "0 1 0 activator_rail[powered=false,shape=north_south]
             1 1 0 lever
             0 2 0 glass",
            cart,
            &[],
        );
        plot.to(10);
        assert_eq!(plot.sim.minecarts()[0].fuse, None, "a dead rail primes nothing");
        plot.click([1, 1, 0]);
        if let Some(at) = unpower_at {
            plot.to(at).click([1, 1, 0]).is([0, 1, 0], "activator_rail[powered=false]");
        }
        plot.to(90).is([0, 2, 0], "glass");
        plot.to(91).is([0, 2, 0], "air");
    }
}

// ---------------------------------------------------------------------------
// Clicks, supports and comparator readings
// ---------------------------------------------------------------------------

#[test]
fn a_click_switches_a_comparator_between_comparing_and_subtracting() {
    let mut plot = Plot::new(
        "0 1 0 composter[level=8]
         1 1 0 comparator[facing=west,mode=compare,powered=false]
         1 1 1 comp:south
         1 1 2 composter[level=3]
         2 1 0 dust:we",
    );
    plot.to(6).is([2, 1, 0], "redstone_wire[power=8]");
    plot.click([1, 1, 0]);
    plot.is([1, 1, 0], "comparator[mode=subtract,powered=true]");
    plot.to(7).is([2, 1, 0], "redstone_wire[power=5]");
    plot.to(16).click([1, 1, 0]).to(17);
    plot.is([1, 1, 0], "comparator[mode=compare,powered=true]");
    plot.is([2, 1, 0], "redstone_wire[power=8]");
}

/// `Level.updateNeighbourForOutputSignal` reaches a comparator through a solid
/// block when what it reads arrives, but nothing tells it when that leaves.
#[test]
fn a_comparator_hears_a_composter_come_home_through_a_block() {
    let mut plot = Plot::new(
        "0 1 3 lever
         1 1 1 air
         1 1 2 composter[level=8]
         1 1 3 sticky_piston[extended=false,facing=north]
         2 1 2 stone
         3 1 2 comp:west
         3 1 3 barrel[facing=up,open=false]
         4 1 2 dust:w",
    );
    plot.to(4).is([4, 1, 2], "redstone_wire[power=8]").click([0, 1, 3]);
    plot.to(16).is([1, 1, 1], "composter").is([4, 1, 2], "redstone_wire[power=8]");
    plot.put([3, 1, 3], 0, "stone", 1);
    plot.to(18).is([4, 1, 2], "redstone_wire[power=0]");
    plot.to(28).click([0, 1, 3]);
    plot.to(31).is([1, 1, 2], "composter").is([4, 1, 2], "redstone_wire[power=0]");
    plot.to(33).is([4, 1, 2], "redstone_wire[power=8]");
}

#[test]
fn a_comparator_hears_a_composter_set_down_behind_a_block() {
    let mut plot = Plot::with(
        "0 1 0 air
         1 1 0 stone
         2 1 0 comp:west
         3 1 0 dust:w",
        "",
        &["composter[level=8]"],
    );
    plot.to(4).place([0, 1, 0], "composter[level=8]");
    plot.to(5).is([3, 1, 0], "redstone_wire[power=0]");
    plot.to(6).is([3, 1, 0], "redstone_wire[power=8]");
}

#[test]
fn a_lever_comes_off_the_side_of_an_extending_piston_but_not_its_back() {
    let mut plot = Plot::new(
        "2 1 0 lever[face=wall,facing=north,powered=false]
         2 1 1 sticky_piston[extended=false,facing=east]
         3 1 1 stone
         5 1 1 air
         1 1 4 lever[face=wall,facing=west,powered=false]
         2 1 4 sticky_piston[extended=false,facing=east]
         3 1 4 stone",
    );
    plot.to(4).click([2, 1, 0]).click([1, 1, 4]).to(5).is([2, 1, 0], "air");
    plot.to(12).is([1, 1, 4], "lever[powered=true]").is([4, 1, 4], "stone");
    plot.to(16).click([1, 1, 4]);
    plot.to(20).is([1, 1, 4], "lever[powered=false]").is([3, 1, 4], "stone");
}

/// `TargetBlock.onPlace` puts out a target that arrives lit with no tick due.
#[test]
fn a_target_pushed_while_lit_goes_out_on_arrival() {
    let mut plot = Plot::new(
        "0 1 0 lever
         1 1 0 sticky_piston[extended=false,facing=east]
         2 1 0 target[power=0]
         3 3 0 air",
    );
    plot.to(4).sim.spawn_arrow([2.5, 3.5, 0.5], [0.0, -0.9, 0.0], None);
    plot.to(6).is([2, 1, 0], "target[power=15]");
    plot.to(10).click([0, 1, 0]).to(13).is([3, 1, 0], "target[power=0]");
}

// ---------------------------------------------------------------------------
// Containers and water
// ---------------------------------------------------------------------------

#[test]
fn a_shulker_box_takes_no_shulker_box() {
    let mut plot = Plot::new(
        "0 1 0 shulker_box[facing=up]
         0 2 0 hopper[enabled=true,facing=down]
         1 1 0 dropper[facing=west,triggered=false]
         2 1 0 lever",
    );
    plot.put([0, 2, 0], 0, "red_shulker_box", 1).put([0, 2, 0], 1, "stone", 2);
    plot.put([1, 1, 0], 0, "blue_shulker_box", 1);
    plot.to(4).click([2, 1, 0]).to(40);
    assert_eq!(plot.items([0, 1, 0]), [(0, "minecraft:stone".to_string(), 2)]);
    assert_eq!(plot.items([0, 2, 0]), [(0, "minecraft:red_shulker_box".to_string(), 1)]);
    assert_eq!(plot.items([1, 1, 0]), [(0, "minecraft:blue_shulker_box".to_string(), 1)]);
}

/// `ChestBlock.updateShape` sets the water flowing when the comparator beside
/// it changes.
#[test]
fn water_runs_from_a_waterlogged_chest() {
    let chest = "chest[facing=north,type=single,waterlogged=true]";
    // Five cells from every edge, so that no drop is near enough to run to.
    let mut plot = Plot::with("5 1 6 comp:north\n10 1 10 air", "", &[chest]);
    plot.to(4).place([5, 1, 5], chest).to(8).put([5, 1, 5], 0, "stone", 3);
    plot.to(10).is([5, 1, 6], "comparator[powered=true]");
    plot.to(14).is([4, 1, 5], "air");
    plot.to(15).is([5, 1, 5], "chest[waterlogged=true]");
    for side in [[4, 1, 5], [6, 1, 5], [5, 1, 4], [5, 1, 6]] {
        plot.is(side, "water[level=1]");
    }
}

#[test]
fn a_waterlogged_rail_runs_and_leaves_its_water() {
    let rail = "rail[shape=east_west,waterlogged=true]";
    let mut plot = Plot::with("10 1 10 air", "", &[rail, "glass"]);
    plot.to(4).place([5, 1, 5], rail).to(8).place([5, 0, 5], "glass");
    plot.to(12).is([4, 1, 5], "air").to(13).is([4, 1, 5], "water[level=1]");
    plot.is([5, 1, 5], "rail[waterlogged=true]");
    plot.to(30).place([5, 0, 5], "air").to(31).is([5, 1, 5], "water[level=0]");
    assert_eq!(plot.sim.item_entities()[0].item.0, "minecraft:rail");
}

/// `SimpleWaterloggedBlock`: a slab takes the water of a bucket, and gives it
/// back.
#[test]
fn a_dispenser_waterlogs_a_slab_and_drains_it_again() {
    let mut plot = Plot::new(
        "0 1 0 lever
         1 1 0 dispenser[facing=east,triggered=false] \
         {Items:[{Slot:0b,id:\"minecraft:water_bucket\",count:1}]}
         2 1 0 smooth_stone_slab[type=bottom,waterlogged=false]",
    );
    plot.to(4).click([0, 1, 0]);
    plot.to(8).is([2, 1, 0], "smooth_stone_slab[type=bottom,waterlogged=true]");
    assert_eq!(plot.items([1, 1, 0]), [(0, "minecraft:bucket".to_string(), 1)]);
    plot.click([0, 1, 0]).to(12).click([0, 1, 0]);
    plot.to(16).is([2, 1, 0], "smooth_stone_slab[type=bottom,waterlogged=false]");
    assert_eq!(plot.items([1, 1, 0]), [(0, "minecraft:water_bucket".to_string(), 1)]);
    assert!(plot.sim.item_entities().is_empty());
}

// ---------------------------------------------------------------------------
// Riding pistons
// ---------------------------------------------------------------------------

/// A sticky piston at each of z 1, 4 and 7, pushing honey, slime and stone east.
const LANES: &str = "0 1 1 lever
     1 1 1 sticky_piston[extended=false,facing=east]
     2 1 1 honey_block
     0 1 4 lever
     1 1 4 sticky_piston[extended=false,facing=east]
     2 1 4 slime_block
     0 1 7 lever
     1 1 7 sticky_piston[extended=false,facing=east]
     2 1 7 stone
     5 1 8 air";

#[track_caller]
fn near(got: [f64; 3], want: [f64; 3]) {
    let close = (0..3).all(|axis| (got[axis] - want[axis]).abs() < 6e-4);
    assert!(close, "{got:?} is not {want:?}");
}

/// `PistonMovingBlockEntity.moveStuckEntities` is for honey alone. The others
/// fall once their floor has gone, each at its next look.
#[test]
fn honey_carries_an_item_and_slime_and_stone_leave_it() {
    let mut plot = Plot::new(LANES);
    plot.to(2);
    for z in [1.5, 4.5, 7.5] {
        plot.sim.spawn_item(("minecraft:iron_ingot".into(), 1), [2.5, 2.0, z], [0.0; 3], 10);
    }
    plot.to(14).click([0, 1, 1]).click([0, 1, 4]).click([0, 1, 7]);
    for (tick, x) in [(15, 3.0), (16, 3.5), (17, 3.5)] {
        plot.to(tick);
        near(plot.sim.item_entities()[0].pos, [x, 1.9375, 1.5]);
    }
    plot.to(30);
    for (index, z) in [(1, 4.5), (2, 7.5)] {
        near(plot.sim.item_entities()[index].pos, [2.5, 1.625, z]);
    }
}

#[test]
fn honey_carries_an_armor_stand_and_slime_and_stone_drop_it() {
    let stand = |y: f64, z: f64| {
        format!(
            "{{pos:[2.5d,{y}d,{z}d],blockPos:[2,{},{}],nbt:{{id:\"minecraft:armor_stand\",\
             OnGround:1b,Motion:[0.0d,0.0d,0.0d],NoGravity:0b}}}}",
            y.floor(),
            z.floor()
        )
    };
    let stands = [stand(1.9375, 1.5), stand(2.0, 4.5), stand(2.0, 7.5)].join(",");
    let mut plot = Plot::with(LANES, &stands, &[]);
    let feet = |plot: &Plot, index: usize| {
        let body = &plot.sim.entity_bodies()[index];
        [(body.min[0] + body.max[0]) / 2.0, body.min[1], (body.min[2] + body.max[2]) / 2.0]
    };
    plot.to(14).click([0, 1, 1]).click([0, 1, 4]).click([0, 1, 7]);
    plot.to(15);
    near(feet(&plot, 0), [3.0, 1.9375, 1.5]);
    plot.to(16);
    near(feet(&plot, 0), [3.5, 1.9375, 1.5]);
    near(feet(&plot, 1), [2.5, 2.0, 4.5]);
    for (tick, y) in [(17, 1.9216), (18, 1.76637), (19, 1.625)] {
        plot.to(tick);
        near(feet(&plot, 1), [2.5, y, 4.5]);
        near(feet(&plot, 2), [2.5, y, 7.5]);
    }
    near(feet(&plot, 0), [3.5, 1.9375, 1.5]);
}

/// An item on a block going up stays on top of it: slime throws it, honey and
/// stone set it down one higher.
#[test]
fn an_item_rides_up_on_honey_and_stone_and_flies_off_slime() {
    let mut blocks = String::new();
    for (x, block) in [(0, "slime_block"), (2, "honey_block"), (4, "stone")] {
        blocks += &format!(
            "{x} 1 0 sticky_piston[extended=false,facing=up]\n{x} 2 0 {block}\n{x} 1 1 lever\n"
        );
    }
    let mut plot = Plot::new(&(blocks + "4 9 1 air"));
    plot.to(2);
    for x in [0.5, 2.5, 4.5] {
        plot.sim.spawn_item(("minecraft:gold_ingot".into(), 1), [x, 3.0, 0.5], [0.0; 3], 10);
    }
    plot.to(16).click([0, 1, 1]).click([2, 1, 1]).click([4, 1, 1]);
    for (tick, slime, honey, stone) in
        [(17, 3.51, 3.4475, 3.51), (18, 4.47, 3.9475, 4.01), (19, 5.3708, 3.9375, 4.0)]
    {
        plot.to(tick);
        for (index, y) in [slime, honey, stone].into_iter().enumerate() {
            let x = 0.5 + 2.0 * index as f64;
            near(plot.sim.item_entities()[index].pos, [x, y, 0.5]);
        }
    }
}

// ---------------------------------------------------------------------------
// Lit TNT and the draws of the seeded world random
// ---------------------------------------------------------------------------

/// An obsidian room, 11 by 7 by 9, around `inside`.
fn blast_room(inside: &str) -> String {
    let mut blocks = String::new();
    for (x, y, z) in (0..11).flat_map(|x| (0..7).flat_map(move |y| (0..9).map(move |z| (x, y, z)))) {
        if [0, 10].contains(&x) || [0, 6].contains(&y) || [0, 8].contains(&z) {
            blocks += &format!("{x} {y} {z} obsidian\n");
        }
    }
    blocks + inside
}

/// The `PrimedTnt` constructor takes the angle of its hop from the world random.
#[test]
fn lit_tnt_hops_the_way_the_seed_says() {
    let blocks = blast_room("5 1 4 tnt[unstable=false]");
    let mut plot = Plot::with(&blocks, "", &["redstone_block"]);
    plot.sim.set_rng_seed(99);
    plot.to(4).place([5, 0, 4], "redstone_block");
    let path = [
        [5.520, 1.160, 4.503],
        [5.539, 1.277, 4.507],
        [5.558, 1.351, 4.510],
        [5.576, 1.384, 4.513],
    ];
    for (tick, at) in (5..).zip(path) {
        plot.to(tick);
        near(plot.sim.primed_tnts()[0].pos, at);
    }
}

/// `TntBlock.wasExploded` lights TNT with a fuse of `nextInt(20) + 10`.
#[test]
fn tnt_in_a_blast_is_lit_with_a_random_fuse() {
    let mut inside = "2 1 4 tnt[unstable=false]\n6 1 4 tnt[unstable=false]\n\
                      9 1 4 glass\n9 2 4 glass\n"
        .to_string();
    for (x, y) in (1..10).flat_map(|x| [(x, 1), (x, 2)]) {
        inside += &format!("{x} {y} 1 obsidian\n{x} {y} 7 obsidian\n");
    }
    let mut plot = Plot::with(&blast_room(&inside), "", &["redstone_block"]);
    // Where vanilla ran it: the order of a blast's blocks hangs on that.
    plot.sim.set_physics_origin(Pos::new(177, 64, 225));
    plot.sim.set_rng_seed(101);
    plot.to(4).place([2, 0, 4], "redstone_block");
    plot.to(83).is([6, 1, 4], "tnt").to(84).is([6, 1, 4], "air");
    assert_eq!(plot.sim.primed_tnts().iter().filter(|tnt| !tnt.removed).count(), 1);
    assert!(plot.sim.item_entities().iter().all(|item| item.item.0 != "minecraft:tnt"));
    plot.to(106).is([9, 1, 4], "glass");
    plot.to(107).is([9, 1, 4], "air").is([9, 2, 4], "air");
}

const NINE: [&str; 9] = [
    "iron_ingot",
    "gold_ingot",
    "diamond",
    "emerald",
    "copper_ingot",
    "coal",
    "quartz",
    "lapis_lazuli",
    "redstone",
];

/// Fire the dropper beside `lever` every eight ticks from `from`, and name what
/// it picks. The barrel at `into` fills up in that order.
fn picks(plot: &mut Plot, lever: [i32; 3], from: u64, count: u64) -> Vec<String> {
    let [x, y, z] = lever;
    for shot in 0..count {
        let at = from + 8 * shot;
        plot.to(at).click(lever).to(at + 4).click(lever);
    }
    plot.to(from + 8 * count);
    let picked = plot.items([x + 2, y, z]);
    picked.into_iter().map(|(_, id, _)| id.replace("minecraft:", "")).collect()
}

/// A lever, a dropper with nine different items, and a barrel, from x 0.
fn lottery(rest: &str, seed: i64, z: i32) -> Plot {
    let mut plot = Plot::new(&format!(
        "0 1 {z} lever
         1 1 {z} dropper[facing=east,triggered=false]
         2 1 {z} barrel[facing=up,open=false]
         {rest}"
    ));
    for (slot, item) in (0..).zip(NINE) {
        plot.put([1, 1, z], slot, item, 1);
    }
    plot.sim.set_rng_seed(seed);
    plot
}

#[test]
fn the_sound_of_a_door_takes_one_draw() {
    let mut plot = lottery(
        "4 1 2 oak_door[facing=east,half=lower,hinge=left,open=false,powered=false]
         4 2 2 oak_door[facing=east,half=upper,hinge=left,open=false,powered=false]",
        66,
        0,
    );
    plot.to(4).click([4, 1, 2]);
    assert_eq!(picks(&mut plot, [0, 1, 0], 8, 1), ["coal"]);
    plot.click([4, 1, 2]);
    assert_eq!(picks(&mut plot, [0, 1, 0], 16, 1), ["coal", "emerald"]);
}

/// Three draws for where a broken torch drops and one for the piston's sound.
#[test]
fn a_drop_takes_three_draws_and_a_piston_stroke_one() {
    let mut plot = lottery(
        "0 1 0 lever
         1 1 0 piston[extended=false,facing=east]
         2 1 0 redstone_torch[lit=true]",
        12,
        4,
    );
    plot.to(4).click([0, 1, 0]);
    assert_eq!(picks(&mut plot, [0, 1, 4], 12, 2), ["gold_ingot", "quartz"]);
}

/// `ServerExplosion.interactWithBlocks` shuffles what each burst reached.
#[test]
fn a_wind_burst_shuffles_the_blocks_it_reached() {
    let mut levers = "8 4 8 air\n".to_string();
    for (x, z) in (2..7).flat_map(|x| [(x, 2), (x, 3), (x, 5), (x, 6)]) {
        levers += &format!("{x} 1 {z} lever\n");
    }
    for x in [1, 2, 3, 5, 6, 7] {
        levers += &format!("{x} 1 4 lever\n");
    }
    let mut plot = Plot::new(&(levers + "1 1 8 lever
         2 1 8 dropper[facing=east,triggered=false]
         3 1 8 barrel[facing=up,open=false]"));
    for (slot, item) in (0..).zip(NINE) {
        plot.put([2, 1, 8], slot, item, 1);
    }
    plot.sim.set_physics_origin(Pos::new(513, 64, 161));
    plot.sim.set_rng_seed(4242);
    for tick in [4, 20] {
        plot.to(tick);
        plot.sim.spawn_wind_charge("minecraft:wind_charge", [4.5, 3.5, 4.5], [0.0, -0.8, 0.0], None);
    }
    let picked = picks(&mut plot, [1, 1, 8], 32, 6);
    let want = ["diamond", "iron_ingot", "quartz", "coal", "lapis_lazuli", "gold_ingot"];
    assert_eq!(picked, want);
}

/// `ItemEntity.tryToMerge` keeps the other stack when both are the same size.
#[test]
fn equal_stacks_merge_into_the_other_one() {
    let mut plot = Plot::new("4 1 4 air");
    for x in [1.5, 1.9] {
        plot.sim.spawn_item(("minecraft:coal".into(), 1), [x, 1.0, 1.5], [0.0; 3], 10);
    }
    plot.to(45);
    let left: Vec<_> = plot.sim.item_entities().iter().filter(|item| !item.removed).collect();
    assert_eq!((left.len(), left[0].item.1), (1, 2));
    near(left[0].pos, [1.9, 1.0, 1.5]);
}

// ---------------------------------------------------------------------------
// What a sculk sensor hears
// ---------------------------------------------------------------------------

/// A sensor at x 5 with a comparator that tells the frequency, and `source` at
/// x 2 or so.
fn listening(source: &str, extra: &[&str]) -> Plot {
    let sensor = "sculk_sensor[power=0,sculk_sensor_phase=inactive,waterlogged=false]";
    let blocks = format!("5 1 2 {sensor}\n6 1 2 comp:west\n7 1 2 dust:w\n2 5 4 air\n{source}");
    Plot::with(&blocks, "", extra)
}

/// The sensor goes off during tick `tick`, having heard `frequency` from three
/// blocks away.
#[track_caller]
fn hears(mut plot: Plot, tick: u64, frequency: u8) {
    plot.to(tick).is([5, 1, 2], "sculk_sensor[sculk_sensor_phase=inactive]");
    plot.to(tick + 1).is([5, 1, 2], "sculk_sensor[power=10,sculk_sensor_phase=active]");
    plot.to(tick + 4).is([7, 1, 2], &format!("redstone_wire[power={frequency}]"));
}

#[test]
fn a_sensor_hears_sand_land_at_2() {
    let mut plot = listening("2 3 2 air", &["sand"]);
    plot.to(10).place([2, 3, 2], "sand");
    hears(plot, 23, 2);
}

#[test]
fn a_sensor_hears_an_item_land_at_2_unless_it_is_wool() {
    for item in ["iron_ingot", "white_wool"] {
        let mut plot = listening("2 3 2 air", &[]);
        plot.to(10);
        plot.sim.spawn_item((format!("minecraft:{item}"), 1), [2.5, 3.0, 2.5], [0.0; 3], 10);
        if item == "iron_ingot" {
            hears(plot, 22, 2);
        } else {
            plot.to(40).is([5, 1, 2], "sculk_sensor[sculk_sensor_phase=inactive]");
        }
    }
}

/// The shot is heard from where the first tick took the arrow, not from where
/// it began.
#[test]
fn a_sensor_hears_an_arrow_shot_at_3() {
    let mut plot = listening("2 1 2 stone", &[]);
    plot.to(10).sim.spawn_arrow([2.5, 3.5, 2.5], [0.0, -0.6, 0.0], None);
    hears(plot, 13, 3);
}

#[test]
fn a_sensor_hears_a_composter_fill_and_a_jukebox_load_at_11() {
    for (block, item) in
        [("composter[level=0]", "pumpkin_pie"), ("jukebox[has_record=false]", "music_disc_cat")]
    {
        let source = format!("2 1 2 {block}\n2 2 2 hopper[enabled=true,facing=down]");
        let mut plot = listening(&source, &[]);
        plot.to(10).put([2, 2, 2], 0, item, 1);
        hears(plot, 13, 11);
    }
}

#[test]
fn a_sensor_hears_what_a_dispenser_sets_down_at_13_and_takes_at_12() {
    for (block, item, frequency) in [
        ("air", "white_shulker_box", 13),
        ("air", "water_bucket", 13),
        ("water[level=0]", "bucket", 12),
    ] {
        // Glass keeps the water in.
        let source = format!(
            "2 1 2 {block}\n2 1 1 glass\n2 1 3 glass\n3 1 2 glass\n\
             1 1 2 dispenser[facing=east,triggered=false] \
             {{Items:[{{Slot:0b,id:\"minecraft:{item}\",count:1}}]}}\n1 2 2 air"
        );
        let mut plot = listening(&source, &["redstone_block"]);
        plot.to(10).place([1, 2, 2], "redstone_block");
        plot.to(12).place([1, 2, 2], "air");
        hears(plot, 16, frequency);
    }
}

/// `RedStoneWireBlock.updateShape`: dust keeps the arms it was saved with until
/// something beside it changes, be it only the power of other dust.
#[test]
fn saved_dust_straightens_when_a_neighbour_changes() {
    // Beside a repeater, at the end of a wire, and a step below one.
    for (dust, rest) in [
        ([3, 1, 1], "2 1 1 dust:ew\n1 1 1 dust:ew"),
        ([2, 1, 1], "3 1 1 dust:ew\n1 1 1 dust:ew"),
        ([2, 1, 1], "3 1 1 stone\n3 2 1 dust:ew\n4 1 1 stone"),
    ] {
        let climb = rest.contains("3 2 1");
        let y = if climb { 2 } else { 1 };
        let [x, _, z] = dust;
        let blocks = format!(
            "5 {y} 1 lever\n4 {y} 1 repeater[delay=1,facing=east,locked=false,powered=false]\n\
             5 0 2 stone\n{x} 1 {z} dust:ns\n{rest}{}",
            if climb { "\n5 1 1 stone" } else { "" }
        );
        let mut plot = Plot::settled(&blocks, "", &[], SettleMode::InWorld);
        plot.sim.discard_recording();
        plot.to(4);
        assert_eq!(plot.sim.compiled_tick_active(), cfg!(feature = "live-wire-plans"));
        let bent = "redstone_wire[east=none,north=side,south=side,west=none,power=0]";
        plot.click([5, y, 1]).to(5).is(dust, bent).to(7);
        let east = if climb { "up" } else { "side" };
        plot.is(dust, &format!("redstone_wire[east={east},north=none,south=none,west=side]"));
        assert!(!plot.at(dust).contains("power=0"), "{}", plot.at(dust));
    }
}

/// The `dust_saved_as_dot` plot: the first power to reach the dust before the dot turns the
/// dot into a line for good, however the network is worked out. With a repeater after the
/// lever the whole network settles inside a tick.
#[test]
fn dust_saved_as_a_dot_becomes_a_line() {
    let repeater = "repeater[delay=1,facing=west,locked=false,powered=false]";
    for (source, power) in [("dust:ew", 13), (repeater, 14)] {
        let blocks = format!(
            "0 1 1 lever\n1 1 1 {source}\n2 1 1 dust:ew\n3 1 1 dust\n\
             4 1 1 redstone_lamp[lit=false]\n6 0 2 stone\n4 3 1 air"
        );
        for (alone, fast) in [(false, false), (true, false), (true, true)] {
            let mut plot = Plot::settled(&blocks, "", &[], SettleMode::InWorld);
            plot.sim.discard_recording();
            plot.sim.set_compiled_tick_suppressed(alone);
            if fast {
                #[cfg(feature = "live-wire-plans")]
                plot.sim.set_fast_wire(true);
            }
            let dot = "redstone_wire[east=none,north=none,power=0,south=none,west=none]";
            plot.is([3, 1, 1], dot).to(2).click([0, 1, 1]).to(6);
            let line = |power: u8| {
                format!("redstone_wire[east=side,north=none,power={power},south=none,west=side]")
            };
            plot.is([4, 1, 1], "redstone_lamp[lit=true]").is([3, 1, 1], &line(power));
            plot.to(12).click([0, 1, 1]).to(20).is([3, 1, 1], &line(0));
        }
    }
}

/// The dispenser lights the TNT it throws, and water carries the charge along
/// from its second tick on: the first move is all hop.
#[test]
fn a_dispenser_throws_lit_tnt_into_running_water() {
    let mut blocks = blast_room(
        "1 1 3 obsidian
         2 1 3 dispenser[facing=east,triggered=false] \
         {Items:[{Slot:0b,id:\"minecraft:tnt\",count:2}]}
         2 2 3 air\n",
    );
    // The current depends on how wide the room is.
    for (x, y) in (1..10).flat_map(|x| (1..6).map(move |y| (x, y))) {
        blocks += &format!("{x} {y} 6 obsidian\n");
    }
    let mut plot = Plot::with(&blocks, "", &["redstone_block", "water[level=0]"]);
    plot.sim.set_rng_seed(304);
    plot.to(2).place([4, 1, 3], "water[level=0]");
    for at in [40, 52] {
        plot.to(at).place([2, 2, 3], "redstone_block");
        plot.to(at + 2).place([2, 2, 3], "air");
        if at == 40 {
            plot.to(44);
            near(plot.sim.primed_tnts()[0].pos, [3.490, 1.160, 3.502]);
            assert_eq!(plot.items([2, 1, 3]), [(0, "minecraft:tnt".to_string(), 1)]);
        }
    }
    let path = [[3.520, 1.160, 3.498], [3.525, 1.277, 3.496], [3.517, 1.351, 3.494]];
    for (tick, at) in (56..).zip(path) {
        plot.to(tick);
        near(plot.sim.primed_tnts()[1].pos, at);
    }
    assert!(plot.items([2, 1, 3]).is_empty());
    assert!(plot.sim.item_entities().is_empty());
    // The first charge goes off before the second moves.
    for (tick, at) in (123..).zip([[3.529, 1.0, 1.756], [3.590, 1.0, 1.490]]) {
        plot.to(tick);
        near(plot.sim.primed_tnts().iter().find(|tnt| !tnt.removed).unwrap().pos, at);
    }
}

/// A block in flight still holds up the TNT on it.
#[test]
fn lit_tnt_rides_the_slime_block_that_throws_it() {
    let blocks = blast_room(
        "4 1 4 sticky_piston[extended=false,facing=up]
         4 2 4 slime_block
         4 3 4 tnt[unstable=false]
         3 1 4 air",
    );
    let mut plot = Plot::with(&blocks, "", &["redstone_block"]);
    plot.sim.set_rng_seed(303);
    plot.to(4).place([5, 3, 4], "redstone_block").to(6).place([5, 3, 4], "air");
    plot.to(30).place([3, 1, 4], "redstone_block");
    for (tick, at) in (31..).zip([[4.510, 3.510, 4.500], [4.510, 4.470, 4.500]]) {
        plot.to(tick);
        near(plot.sim.primed_tnts()[0].pos, at);
    }
}

/// `PistonMovingBlockEntity.moveCollidedEntities` gives what slime hits a speed
/// of one block a tick; honey only moves it.
#[test]
fn slime_flings_an_armor_stand_and_honey_does_not() {
    let mut blocks = "0 2 1 lever[face=wall,facing=west,powered=false]
         1 2 1 sticky_piston[extended=false,facing=east]
         8 2 1 sticky_piston[extended=false,facing=west]
         9 2 1 lever[face=wall,facing=east,powered=false]
         9 5 2 air\n"
        .to_string();
    for x in 2..8 {
        blocks += &format!("{x} 1 1 obsidian\n");
    }
    for (x, y) in [2, 3, 6, 7].into_iter().flat_map(|x| [(x, 2), (x, 3)]) {
        let block = if x < 4 { "slime_block" } else { "honey_block" };
        blocks += &format!("{x} {y} 1 {block}\n");
    }
    let stand = "{pos:[4.5,2.0,1.5],blockPos:[4,2,1],nbt:{id:\"minecraft:armor_stand\",\
                 OnGround:1b,Motion:[0.0d,0.0d,0.0d],NoGravity:0b}}";
    let mut plot = Plot::with(&blocks, stand, &[]);
    let mut x_at = |tick: u64, x: f64| {
        plot.to(tick);
        let mc_tick::entity::BodyPhysics::Ballistic { pos, .. } = plot.sim.bodies()[0].physics
        else {
            panic!("the stand moves freely");
        };
        near(pos, [x, 2.0, 1.5]);
        match tick {
            4 => drop(plot.click([0, 2, 1])),
            20 => drop(plot.click([9, 2, 1])),
            40 => drop(plot.click([0, 2, 1]).click([9, 2, 1])),
            _ => {}
        }
    };
    x_at(4, 4.5);
    x_at(6, 5.760);
    for tick in 7..=20 {
        x_at(tick, 5.8125);
    }
    x_at(21, 5.303);
    x_at(40, 5.250);
    x_at(41, 5.760);
    x_at(42, 6.270);
}

/// `HopperBlockEntity.getEntityContainer` draws from the world random to choose
/// among the container carts it finds, even when it finds a single empty one.
#[test]
fn a_hopper_under_a_cart_takes_a_draw_every_tick() {
    let cart = "{pos:[2.5,2.0625,1.5],blockPos:[2,2,1],nbt:{id:\"minecraft:chest_minecart\",\
                OnGround:0b,Motion:[0.0d,0.0d,0.0d]}}";
    let mut plot = Plot::settled(
        "1 1 1 stone
         2 1 1 hopper[enabled=false,facing=south]
         3 1 1 stone
         2 1 0 redstone_block
         1 2 1 rail[shape=east_west,waterlogged=false]
         2 2 1 rail[shape=east_west,waterlogged=false]
         3 2 1 rail[shape=east_west,waterlogged=false]
         2 1 2 barrel[facing=up,open=false]
         4 1 3 lever
         5 1 3 dropper[facing=east,triggered=false]
         6 1 3 barrel[facing=up,open=false]",
        cart,
        &[],
        SettleMode::Quiet,
    );
    for (slot, item) in (0..).zip(NINE) {
        plot.put([5, 1, 3], slot, item, 1);
    }
    plot.sim.set_rng_seed(6002);
    plot.to(4).place([2, 1, 0], "air");
    assert_eq!(
        picks(&mut plot, [4, 1, 3], 10, 5),
        ["quartz", "coal", "copper_ingot", "lapis_lazuli", "diamond"]
    );
}

/// Block entities tick one after another, so an item can pass through two
/// hoppers in a tick, though the second had nothing to do when the tick began.
#[test]
fn a_hopper_takes_an_item_in_the_tick_it_arrives() {
    let mut plot = Plot::new(
        "1 3 2 barrel[facing=up,open=false]
         2 3 2 barrel[facing=up,open=false]
         1 2 2 hopper[enabled=true,facing=east]
         2 2 2 hopper[enabled=true,facing=east]
         3 2 2 barrel[facing=up,open=false]
         2 1 2 hopper[enabled=true,facing=south]
         2 1 3 barrel[facing=up,open=false]",
    );
    plot.to(4).put([1, 3, 2], 0, "iron_ingot", 6).put([2, 3, 2], 0, "gold_ingot", 6);
    let one = |item: &str| vec![(0, format!("minecraft:{item}"), 1)];
    plot.to(5);
    assert_eq!(plot.items([2, 1, 2]), one("gold_ingot"));
    assert_eq!(plot.items([2, 2, 2]), []);
    plot.to(13);
    assert_eq!(plot.items([2, 1, 2]), one("iron_ingot"));
    assert_eq!(plot.items([2, 1, 3]), one("gold_ingot"));
    plot.to(120);
    assert_eq!(plot.items([3, 2, 2]), [(0, "minecraft:iron_ingot".to_string(), 5)]);
    assert_eq!(
        plot.items([2, 1, 3]),
        [(0, "minecraft:gold_ingot".to_string(), 6), (1, "minecraft:iron_ingot".to_string(), 1)]
    );
}

/// A hopper under the chest does not stop its water. The floor goes on past the
/// trench, as it does in the world, or the water would run to the edge.
#[test]
fn water_runs_from_a_waterlogged_chest_over_a_hopper() {
    let chest = "chest[facing=north,type=single,waterlogged=true]";
    let mut blocks = "7 0 7 hopper[enabled=true,facing=east]
         8 0 7 barrel[facing=up,open=false]
         7 1 8 comp:north
         7 1 9 dust:ew
         8 1 9 dust:ew
         5 1 7 glass
         14 1 7 glass
         20 1 16 air\n"
        .to_string();
    for x in 5..15 {
        blocks += &format!("{x} 1 6 glass\n");
        if x != 7 {
            blocks += &format!("{x} 1 8 glass\n");
        }
    }
    let mut plot = Plot::with(&blocks, "", &[chest]);
    plot.to(4).place([7, 1, 7], chest).to(8).put([7, 1, 7], 0, "stone", 3);
    plot.to(14).is([6, 1, 7], "air");
    plot.to(15).is([6, 1, 7], "water[level=1]").is([8, 1, 7], "water[level=1]");
    plot.to(20).is([9, 1, 7], "water[level=2]");
    plot.to(25).is([6, 1, 9], "water[level=3]").is([8, 1, 9], "water[level=3]");
    plot.to(40).is([13, 1, 7], "water[level=6]").is([11, 1, 9], "water[level=6]");
}
