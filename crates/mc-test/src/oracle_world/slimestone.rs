//! Slimestone and technical contraptions: flying machines with docks, lanes and
//! cargo, elevators, instant and zero-tick wiring, door parts, shulker and
//! sorter edge cases, copper bulb registers, and machines set off by carts,
//! arrows, wind charges and TNT.
//!
//! The engine is the eight-block one of `mc_lab::slimestone::modules` and the
//! MCP's `slime.place_module`, cell for cell, so what flies here is what those
//! tools build. These plots go at the end of each category's row and are at most
//! ten deep, so none that came before them moves.

use super::generate::Draft;
use super::spec::add;

const SLIME: &str = "slime_block";
const HONEY: &str = "honey_block";
const BULB: &str = "waxed_copper_bulb";
const NINE: [(u8, &str, u8); 9] = [
    (0, "iron_ingot", 1),
    (1, "gold_ingot", 1),
    (2, "diamond", 1),
    (3, "emerald", 1),
    (4, "copper_ingot", 1),
    (5, "coal", 1),
    (6, "quartz", 1),
    (7, "lapis_lazuli", 1),
    (8, "redstone", 1),
];
const CART_REST: &str = "OnGround:1b,Motion:[0.0d,0.0d,0.0d]";
const STAND: &str =
    r#"{id:"minecraft:armor_stand",OnGround:1b,Motion:[0.0d,0.0d,0.0d],NoGravity:0b}"#;

/// Every slimestone plot, in catalog order.
pub fn all() -> Vec<Draft> {
    let mut plots = Vec::new();
    plots.extend(shuttles());
    plots.extend(lanes());
    plots.extend(obstacles());
    plots.extend(elevators());
    plots.extend(instant());
    plots.extend(door_parts());
    plots.extend(shulkers());
    plots.extend(sorters());
    plots.extend(bulbs());
    plots.extend(crossovers());
    plots.extend(charges());
    plots
}

fn unit(direction: &str) -> [i32; 3] {
    match direction {
        "east" => [1, 0, 0],
        "west" => [-1, 0, 0],
        "up" => [0, 1, 0],
        "down" => [0, -1, 0],
        "south" => [0, 0, 1],
        "north" => [0, 0, -1],
        _ => panic!("no such direction: {direction}"),
    }
}

fn opposite(direction: &str) -> &'static str {
    match direction {
        "east" => "west",
        "west" => "east",
        "up" => "down",
        "down" => "up",
        "south" => "north",
        "north" => "south",
        _ => panic!("no such direction: {direction}"),
    }
}

/// The eight-block engine:
///
/// ```text
/// <O >S K  K      `side` row
/// K  K  <S >O     hull row, starting at `at`
/// ```
///
/// Columns run along `way`. One block every ten ticks.
#[derive(Clone, Copy)]
struct Engine {
    at: [i32; 3],
    way: &'static str,
    side: &'static str,
    block: &'static str,
    /// A sticky pusher can fetch the front half back; a plain one cannot.
    two_way: bool,
}

impl Engine {
    /// `along` blocks ahead of the hull's tail, in the hull row (0) or the side row (1).
    fn cell(&self, along: i32, row: i32) -> [i32; 3] {
        let (ahead, side) = (unit(self.way), unit(self.side));
        std::array::from_fn(|i| self.at[i] + along * ahead[i] + row * side[i])
    }

    /// What the rear observer watches: a change here sends it off.
    fn go(&self) -> [i32; 3] {
        self.cell(-1, 1)
    }

    /// What the front observer watches once the engine has moved `far` blocks.
    fn back(&self, far: i32) -> [i32; 3] {
        self.cell(4 + far, 0)
    }

    fn build(&self, plot: Draft) -> Draft {
        let (ahead, behind) = (self.way, opposite(self.way));
        let pusher = if self.two_way {
            "sticky_piston"
        } else {
            "piston"
        };
        plot.row(self.cell(0, 1), &format!("observer[facing={behind}]"))
            .row(self.cell(1, 1), &format!("{pusher}[facing={ahead}]"))
            .row(self.cell(2, 1), self.block)
            .row(self.cell(3, 1), self.block)
            .row(self.cell(0, 0), self.block)
            .row(self.cell(1, 0), self.block)
            .row(self.cell(2, 0), &format!("sticky_piston[facing={behind}]"))
            .row(self.cell(3, 0), &format!("observer[facing={ahead}]"))
    }
}

/// An engine going east in the plane `z`, its hull on y 2 starting at `x`.
fn eastbound(x: i32, z: i32, block: &'static str, two_way: bool) -> Engine {
    Engine {
        at: [x, 2, z],
        way: "east",
        side: "up",
        block,
        two_way,
    }
}

fn flyer(id: &str, category: &'static str, name: &str, size: [i32; 3], doc: &str) -> Draft {
    Draft::new(id, category, name, size)
        .doc(doc)
        .tags(&["piston", "observer", "flying-machine", "slimestone"])
        .as_authored()
}

fn wire(power: u8) -> String {
    format!("redstone_wire[power={power}]")
}

/// After `tick`, the container at `at` holds exactly `items`.
fn holds(plot: Draft, tick: u64, at: [i32; 3], items: &[(&str, u32)]) -> Draft {
    let items: serde_json::Map<_, _> = items
        .iter()
        .map(|(id, n)| (format!("minecraft:{id}"), (*n).into()))
        .collect();
    let check =
        serde_json::json!({"tick": tick, "expect": "items", "region": [at, at], "items": items});
    plot.check(&check.to_string())
}

const PUSHER_IN: &str = "piston[extended=false,facing=east]";
const STICKY_IN: &str = "sticky_piston[extended=false,facing=east]";

// ---------------------------------------------------------------------------
// Docks and stations
// ---------------------------------------------------------------------------

/// A two-way engine between obsidian docks `far` blocks apart. The docks stand
/// beside each observer's line of sight; what it sees is changed to call it.
fn docked(plot: Draft, engine: Engine, far: i32) -> Draft {
    engine
        .build(plot)
        .row(engine.cell(-1, 0), "obsidian")
        .row(engine.cell(4 + far, 1), "obsidian")
}

fn shuttles() -> Vec<Draft> {
    let slime = eastbound(1, 1, SLIME, true);
    let honey = Engine {
        at: [1, 2, 1],
        way: "south",
        side: "up",
        block: HONEY,
        two_way: true,
    };
    let caller = eastbound(3, 1, SLIME, true);
    let far = 4;
    vec![
        docked(
            flyer(
                "shuttle_slime_docks",
                "pistons",
                "Shuttle between docks",
                [12, 5, 3],
                "The two-way engine flies five blocks to an obsidian dock and comes to rest whole. \
                 A block set down in front of its other observer sends it home.",
            )
            .tags(&["slime"]),
            slime,
            5,
        )
        .place(4, slime.go(), "obsidian")
        .place(80, slime.back(5), "obsidian")
        .is(78, [7, 3, 1], STICKY_IN)
        .is(78, [9, 2, 1], "observer[facing=east,powered=false]")
        .is(150, [2, 3, 1], STICKY_IN)
        .is(150, [4, 2, 1], "observer[facing=east,powered=false]")
        .horizon(150),
        docked(
            flyer(
                "shuttle_honey_docks_south",
                "pistons",
                "Honey shuttle, north to south",
                [3, 5, 10],
                "The same shuttle in honey and along z. Honey conducts nothing, and need not: each \
                 observer sits right behind its piston.",
            )
            .tags(&["honey"]),
            honey,
            3,
        )
        .place(4, honey.go(), "obsidian")
        .place(60, honey.back(3), "obsidian")
        .is(58, [1, 3, 5], "sticky_piston[extended=false,facing=south]")
        .is(110, [1, 3, 2], "sticky_piston[extended=false,facing=south]")
        .horizon(110),
        caller
            .build(flyer(
                "shuttle_lever_stations",
                "machines",
                "Shuttle with call levers",
                [14, 5, 3],
                "A hopper stops the machine at each end, and a lever behind it locks the hopper. \
                 The observer sees the hopper's state change and leaves, on either edge of the lever.",
            ))
            .tags(&["slime", "hopper", "lever"])
            .row(
                [0, 3, 1],
                "wlever:west stone hopper[facing=down,enabled=true]",
            )
            .row(
                caller.back(far),
                "hopper[facing=down,enabled=true] stone wlever:east",
            )
            .click([0, 3, 1], &[4, 140])
            .click([13, 2, 1], &[70])
            .is(68, [8, 3, 1], STICKY_IN)
            .is(138, [4, 3, 1], STICKY_IN)
            .is(138, [11, 2, 1], "hopper[enabled=false]")
            .is(200, [8, 3, 1], STICKY_IN)
            .horizon(200),
    ]
}

// ---------------------------------------------------------------------------
// Lanes, trains and cargo
// ---------------------------------------------------------------------------

fn lanes() -> Vec<Draft> {
    let far = 7;
    let port = Engine {
        at: [1, 2, 1],
        way: "east",
        side: "south",
        block: SLIME,
        two_way: true,
    };
    let starboard = Engine {
        at: [1, 2, 4],
        side: "north",
        block: HONEY,
        ..port
    };
    let mut dual = starboard
        .build(port.build(flyer(
            "flyer_dual_lane_return",
            "pistons",
            "Slime and honey lanes, both ways",
            [13, 4, 6],
            "Two engines side by side, slime against honey, fly as one because neither sticks to \
             the other. Changing what both front observers see brings the pair home in step.",
        )))
        .tags(&["slime", "honey", "interleaved"])
        .col([12, 2, 0], "obsidian*6")
        .row([0, 2, 1], "obsidian")
        .row([0, 2, 4], "obsidian");
    for lane in [port, starboard] {
        dual = dual.place(4, lane.go(), "stone").dig(5, lane.go()).place(
            94,
            lane.back(far),
            "crying_obsidian",
        );
    }

    let mut staggered = flyer(
        "flyer_lanes_out_of_step",
        "pistons",
        "Three lanes out of step",
        [13, 5, 5],
        "Three lanes started a few ticks apart. Out of step, each lane's hull slides beside its \
         neighbour's pistons and observers, which it does stick to, so the lanes drag one another \
         about on the way. All three still reach the wall whole.",
    )
    .tags(&["slime", "honey", "interleaved"]);
    for (z, block, tick) in [(1, SLIME, 4), (2, HONEY, 7), (3, SLIME, 11)] {
        let lane = eastbound(1, z, block, false);
        staggered = lane.build(staggered).place(tick, lane.go(), "obsidian");
    }
    let mut in_step = flyer(
        "flyer_three_lanes_in_step",
        "pistons",
        "Three lanes in step",
        [13, 5, 5],
        "Slime, honey and slime side by side, thirty-two blocks with their cargo. No push moves more \
         than eight of them, since lanes in step never stick to each other.",
    )
    .tags(&["slime", "honey", "interleaved", "push-limit"]);
    for (z, block) in [(1, SLIME), (2, HONEY), (3, SLIME)] {
        let lane = eastbound(1, z, block, false);
        in_step = lane.build(in_step).place(4, lane.go(), "obsidian");
    }
    in_step = in_step
        .row([3, 3, 0], "stone*2")
        .row([3, 3, 4], "oak_planks*2")
        .row([3, 4, 1], "stone*2")
        .row([3, 4, 3], "oak_planks*2");
    for y in 2..=3 {
        staggered = staggered.col([12, y, 0], "obsidian*5");
        in_step = in_step.col([12, y, 0], "obsidian*5");
    }

    // The front half is four blocks. Eight more make twelve, and nine thirteen.
    let mut limit = flyer(
        "flyer_push_limit",
        "pistons",
        "Cargo at the push limit",
        [13, 6, 9],
        "Two slime engines differ by one stone. The first pushes exactly twelve blocks and flies to \
         the wall; the second would have to push thirteen and never leaves.",
    )
    .tags(&["slime", "push-limit"]);
    for (z, over) in [(2, false), (6, true)] {
        let engine = eastbound(1, z, SLIME, false);
        limit = engine
            .build(limit)
            .row([3, 4, z], "slime_block stone")
            .row([3, 5, z], "stone")
            .row([3, 4, z - 1], "stone")
            .row([3, 4, z + 1], "stone")
            .row([4, 3, z - 1], "stone")
            .row([4, 3, z + 1], "stone")
            .row([5, 3, z], "stone")
            .place(4, engine.go(), "obsidian")
            .row([12, 3, z], "obsidian");
        if over {
            limit = limit.row([2, 4, z], "stone");
        }
    }

    let (rear, front) = (eastbound(1, 1, SLIME, false), eastbound(5, 1, HONEY, false));
    let train = front
        .build(rear.build(flyer(
            "flyer_train_jams",
            "pistons",
            "Engines nose to tail jam",
            [18, 5, 3],
            "A slime engine right behind a honey one. The two hulls do not stick, but each sticks to \
             the observer the other one turns to it, so neither can move without the whole train and \
             that is too heavy. The front half gets one block away and no further.",
        )))
        .tags(&["slime", "honey", "push-limit"])
        .row([17, 2, 1], "obsidian")
        .row([17, 3, 1], "obsidian")
        // The honey engine's rear observer watches the slime engine's nose.
        .place(4, rear.go(), "obsidian")
        .is(60, [2, 3, 1], PUSHER_IN)
        .is(60, [7, 2, 1], "air")
        .is(60, [8, 2, 1], "sticky_piston[extended=false,facing=west]")
        .horizon(80);
    let leader = eastbound(7, 1, HONEY, false);
    let convoy = leader
        .build(rear.build(flyer(
            "flyer_convoy",
            "pistons",
            "Convoy with room between",
            [18, 5, 3],
            "The same two engines with two blocks between them fly in convoy. At the wall the slime \
             engine closes the gap and stops against the honey one.",
        )))
        .tags(&["slime", "honey"])
        .row([17, 2, 1], "obsidian")
        .row([17, 3, 1], "obsidian")
        .place(4, rear.go(), "obsidian")
        .place(4, leader.go(), "stone")
        .dig(5, leader.go())
        .horizon(130);
    vec![
        dual.is(92, [9, 2, 2], STICKY_IN)
            .is(92, [9, 2, 3], STICKY_IN)
            .is(185, [2, 2, 2], STICKY_IN)
            .is(185, [2, 2, 3], STICKY_IN)
            .horizon(185),
        staggered
            .is(60, [10, 3, 1], "slime_block")
            .is(60, [8, 3, 3], "slime_block")
            .is(110, [9, 3, 1], PUSHER_IN)
            .is(110, [9, 3, 2], PUSHER_IN)
            .is(110, [9, 3, 3], PUSHER_IN)
            .horizon(110),
        in_step
            .is(100, [9, 3, 1], PUSHER_IN)
            .is(100, [9, 3, 2], PUSHER_IN)
            .is(100, [9, 3, 3], PUSHER_IN)
            .is(100, [11, 4, 1], "stone")
            .is(100, [11, 3, 4], "oak_planks")
            .horizon(100),
        limit
            .is(90, [8, 3, 2], PUSHER_IN)
            .is(90, [9, 5, 2], "stone")
            .is(90, [2, 3, 6], PUSHER_IN)
            .horizon(90),
        train,
        convoy,
    ]
}

// ---------------------------------------------------------------------------
// Things in the way
// ---------------------------------------------------------------------------

fn obstacles() -> Vec<Draft> {
    let engine = eastbound(1, 1, SLIME, false);
    let wall = |plot: Draft| plot.row([12, 2, 1], "obsidian").row([12, 3, 1], "obsidian");
    let starter = wall(engine.build(flyer(
        "flyer_note_block_starter",
        "pistons",
        "Started from a note block",
        [13, 6, 3],
        "An observer that stays behind watches a note block, and the engine's own observer watches \
         that observer. One click on the note block and the machine leaves it standing there.",
    )))
    .tags(&["slime", "note-block"])
    .row([0, 3, 1], "observer[facing=up]")
    .row([0, 4, 1], "note_block")
    .click([0, 4, 1], &[4])
    .is(100, [0, 3, 1], "observer[facing=up,powered=false]")
    .is(100, [9, 3, 1], PUSHER_IN);

    let (free, caught) = (eastbound(1, 1, SLIME, false), eastbound(1, 5, SLIME, false));
    let mut corridor = caught
        .build(free.build(flyer(
            "flyer_glazed_corridor",
            "pistons",
            "Glazed walls let it by",
            [13, 5, 8],
            "Slime does not stick to glazed terracotta, so a machine flies between walls of it. \
             Between walls of stone it moves one block, touches more than it can carry, and stops.",
        )))
        .tags(&["slime", "glazed-terracotta"]);
    for (z, wall) in [(1, "white_glazed_terracotta*7"), (5, "stone*7")] {
        for y in 2..=3 {
            corridor = corridor
                .row([5, y, z - 1], wall)
                .row([5, y, z + 1], wall)
                .row([12, y, z], "obsidian");
        }
        corridor = corridor.place(4, [0, 3, z], "obsidian");
    }

    let mower = wall(engine.build(flyer(
        "flyer_mows_torches",
        "pistons",
        "Breaks what it flies through",
        [13, 5, 3],
        "Torches in the way are broken, not pushed, and count for nothing against the limit. The \
         glazed terracotta they stood on stays behind.",
    )))
    .tags(&["slime", "torch"])
    .row(
        [7, 1, 1],
        "white_glazed_terracotta . white_glazed_terracotta",
    )
    .row([7, 2, 1], "soul_torch . soul_torch")
    .row([8, 3, 2], "white_glazed_terracotta")
    .row([8, 3, 1], "soul_wall_torch[facing=north]")
    .place(4, engine.go(), "obsidian");

    // Obsidian does not stick, so the trough can touch the machine.
    let mut pool = engine
        .build(flyer(
            "flyer_through_water",
            "pistons",
            "Flying through a waterfall",
            [14, 6, 3],
            "Water falls across the machine's path into a trough. The blocks push it aside as they \
             pass and it closes behind them.",
        ))
        .tags(&["slime", "fluids", "water"])
        .place(2, [8, 4, 1], "water[level=0]")
        .place(60, engine.go(), "crying_obsidian");
    for y in 1..=4 {
        pool = pool
            .row([0, y, 0], "obsidian*14")
            .row([0, y, 2], "obsidian*14")
            .row([0, y, 1], "obsidian")
            .row([13, y, 1], "obsidian");
    }

    let halted = wall(engine.build(flyer(
        "flyer_roadblock_restart",
        "pistons",
        "Held up and sent on",
        [13, 5, 3],
        "Obsidian in front of the hull stops the machine for good: no observer sees it go away \
         again. Another touch behind the machine starts it once more.",
    )))
    .tags(&["slime"])
    .place(4, engine.go(), "obsidian")
    .place(6, [9, 3, 1], "obsidian")
    .dig(80, [9, 3, 1])
    .place(100, [4, 3, 1], "obsidian");

    let mut head_on = flyer(
        "flyer_head_on",
        "pistons",
        "Head-on",
        [20, 5, 5],
        "Machines meet nose to nose. Slime against slime sticks and slime against honey only pushes, \
         and it makes no difference: in both lanes neither passes, and pistons go on working in vain.",
    )
    .tags(&["slime", "honey"]);
    for (z, other) in [(1, SLIME), (3, HONEY)] {
        let there = eastbound(1, z, SLIME, false);
        let here = Engine {
            at: [18, 2, z],
            way: "west",
            block: other,
            ..there
        };
        head_on = here
            .build(there.build(head_on))
            .row([0, 2, z], "obsidian")
            .row([19, 2, z], "obsidian")
            .place(4, there.go(), "obsidian")
            .place(4, here.go(), "obsidian");
    }
    vec![
        starter.horizon(100),
        corridor
            .is(100, [9, 3, 1], PUSHER_IN)
            .is(100, [3, 3, 5], PUSHER_IN)
            .horizon(100),
        mower
            .watch_fields(&["blocks"])
            .is(100, [9, 3, 1], PUSHER_IN)
            .is(100, [7, 1, 1], "white_glazed_terracotta")
            .is(100, [7, 2, 1], "air")
            .horizon(100),
        pool.is(55, [8, 3, 1], "water[level=8]")
            .is(95, [8, 3, 1], "slime_block")
            .is(170, [8, 3, 1], "water[level=8]")
            .is(170, [10, 3, 1], PUSHER_IN)
            .horizon(170),
        halted
            .is(78, [6, 3, 1], PUSHER_IN)
            .is(99, [6, 3, 1], PUSHER_IN)
            .is(160, [9, 3, 1], PUSHER_IN)
            .horizon(160),
        head_on
            .is(130, [6, 3, 1], PUSHER_IN)
            .is(130, [9, 3, 1], "slime_block")
            .is(130, [6, 3, 3], PUSHER_IN)
            .is(130, [10, 3, 3], "honey_block")
            .horizon(130),
    ]
}

// ---------------------------------------------------------------------------
// Elevators
// ---------------------------------------------------------------------------

fn elevators() -> Vec<Draft> {
    let up = |y: i32, block| Engine {
        at: [1, y, 1],
        way: "up",
        side: "east",
        block,
        two_way: true,
    };
    let (slime, honey, called) = (up(2, SLIME), up(2, HONEY), up(6, SLIME));
    let mut down = flyer(
        "elevator_two_lanes_down",
        "machines",
        "Slime and honey going down",
        [4, 16, 4],
        "Two lanes descend side by side and stop on obsidian. Slime would take an ordinary floor \
         with it.",
    )
    .tags(&["slime", "honey", "interleaved", "elevator"]);
    for (z, block) in [(1, SLIME), (2, HONEY)] {
        let lane = Engine {
            at: [1, 13, z],
            way: "down",
            side: "east",
            block,
            two_way: false,
        };
        down = lane
            .build(down)
            .row([1, 0, z], "obsidian*2")
            .place(4, lane.go(), "obsidian");
    }
    // Something riding on a rail on a block a piston raises.
    let mut lift = Draft::new(
        "elevator_lifts_rail_and_cart",
        "rails",
        "Rail and cart lifted together",
        [10, 7, 4],
    )
    .doc(
        "A piston raises a block with a rail on it and a cart on the rail. On stone the rail goes up \
         but is left without support when the stone goes back. Honey is no support for a rail, which \
         drops at the first stroke. Slime holds its rail both ways.",
    )
    .tags(&["piston", "minecart", "rail", "slime", "honey", "elevator"])
    .as_authored()
    .horizon(60);
    for (x, block) in [(1, "stone"), (4, HONEY), (7, SLIME)] {
        lift = lift
            .up(
                [x, 1, 1],
                &format!("sticky:up {block} rail[shape=east_west]"),
            )
            .row([x, 1, 2], "lever")
            .entity(
                [f64::from(x) + 0.5, 3.0625, 1.5],
                &format!(r#"{{id:"minecraft:minecart",{CART_REST}}}"#),
            )
            .click([x, 1, 2], &[4, 34]);
    }
    let lift = lift
        .is(20, [1, 4, 1], "rail")
        .is(20, [4, 4, 1], "air")
        .is(20, [7, 4, 1], "rail")
        .is(60, [1, 4, 1], "air")
        .is(60, [7, 3, 1], "rail");
    let climbing = "sticky_piston[extended=false,facing=up]";
    vec![
        docked(
            flyer(
                "elevator_slime_up_and_down",
                "machines",
                "Slime elevator",
                [4, 14, 3],
                "The two-way engine stood on end. It climbs six blocks to its upper dock, waits, \
                 and comes back down when the cell its top observer watches changes.",
            )
            .tags(&["slime", "elevator"]),
            slime,
            6,
        )
        .place(4, slime.go(), "obsidian")
        .place(90, slime.back(6), "obsidian")
        .is(88, [2, 9, 1], climbing)
        .is(170, [2, 3, 1], climbing)
        .horizon(170),
        docked(
            flyer(
                "elevator_honey_deck_rider",
                "machines",
                "Honey elevator with a rider",
                [5, 15, 3],
                "A honey elevator with a cobblestone deck and an armor stand on it. The deck shoves \
                 the stand up a block at a time and leaves it to fall after on the way down.",
            )
            .tags(&["honey", "elevator", "armor-stand"])
            .row([3, 5, 1], "cobblestone")
            .row([2, 5, 0], "cobblestone")
            .row([2, 5, 2], "cobblestone")
            .entity([3.5, 6.0, 1.5], STAND),
            honey,
            6,
        )
        .place(4, honey.go(), "obsidian")
        .place(90, honey.back(6), "obsidian")
        .watch_fields(&["blocks", "bodies"])
        .is(88, [2, 9, 1], climbing)
        .is(170, [2, 3, 1], climbing)
        .horizon(170),
        called
            .build(flyer(
                "elevator_call_stations",
                "machines",
                "Elevator with call levers",
                [4, 20, 3],
                "A lever-locked hopper at the top and the bottom stops the elevator and calls it. \
                 A hopper conducts nothing, so the piston hanging beside it is not set off.",
            ))
            .tags(&["slime", "hopper", "lever", "elevator"])
            .up(
                [2, 3, 1],
                "lever[face=ceiling,facing=north] stone hopper[facing=down,enabled=true]",
            )
            .up(
                called.back(5),
                "hopper[facing=down,enabled=true] stone lever",
            )
            .click([2, 3, 1], &[4])
            .click([1, 17, 1], &[80])
            .is(78, [2, 12, 1], climbing)
            .is(150, [2, 7, 1], climbing)
            .horizon(150),
        down.is(120, [2, 3, 1], "piston[extended=false,facing=down]")
            .is(120, [2, 3, 2], "piston[extended=false,facing=down]")
            .horizon(120),
        lift,
    ]
}

// ---------------------------------------------------------------------------
// Instant repeaters and zero ticks
// ---------------------------------------------------------------------------

fn instant() -> Vec<Draft> {
    // Every listener has its own redstone block at z 1.
    let listeners = [
        (0, "sticky:south stone"),
        (2, "rep:south lamp"),
        (4, "comp:south lamp"),
        (6, BULB),
        (8, "lamp"),
        (10, "dropper:south barrel"),
        (12, "obs:south lamp"),
        (14, "note_block"),
    ];
    let mut hears = Draft::new(
        "zero_tick_who_hears",
        "pistons",
        "Who hears a zero-tick pulse",
        [15, 2, 5],
    )
    .doc(
        "A redstone block appears and vanishes within one tick. A bulb and a lamp act at once, and a \
         repeater, a dropper and an observer have already booked their reaction. A piston and a \
         comparator look again when their turn comes, and see nothing. Then a one-tick pulse.",
    )
    .tags(&["zero-tick", "piston", "pulse"])
    .items([10, 1, 2], &[(0, "stone", 8)])
    .items([10, 1, 3], &[])
    .is(5, [0, 1, 2], "sticky_piston[extended=false]")
    .is(5, [6, 1, 2], "waxed_copper_bulb[lit=true]")
    .is(5, [8, 1, 2], "redstone_lamp[lit=true]")
    .is(6, [0, 1, 2], "sticky_piston[extended=false]")
    .is(6, [2, 1, 2], "repeater[powered=true]")
    .is(6, [4, 1, 2], "comparator[powered=false]")
    .is(6, [12, 1, 2], "observer[powered=true]")
    .is(21, [6, 1, 2], "waxed_copper_bulb[lit=false]")
    .is(37, [0, 1, 2], "sticky_piston[extended=true]")
    .horizon(56);
    hears = holds(hears, 12, [10, 1, 3], &[("stone", 1)]);
    for (x, parts) in listeners {
        hears = hears
            .col([x, 1, 2], parts)
            .place(4, [x, 1, 1], "rs")
            .dig(4, [x, 1, 1])
            .place(20, [x, 1, 1], "rs")
            .dig(20, [x, 1, 1])
            .pulse(36, [x, 1, 1], 1);
    }
    let mut fan = Draft::new(
        "zero_tick_fan_out",
        "pistons",
        "One zero tick, three pistons",
        [12, 2, 10],
    )
    .doc(
        "The generator of the zero-tick chain drives a line of dust instead. All three sticky \
         pistons on it throw their block and come back without it, and the next pulse fetches it.",
    )
    .tags(&["zero-tick", "piston", "dust", "update-order"])
    .row([0, 1, 6], "lever")
    .col([1, 1, 5], "dust*4")
    .row([2, 1, 5], "rep:east:1 rep:east:1 stone dust*6")
    .row([2, 1, 8], "rep:east:1 dust dust")
    .col([4, 1, 6], "sticky:north rep:north:1")
    .click([0, 1, 6], &[4, 30, 50])
    .is(26, [6, 1, 1], "stone")
    .is(26, [8, 1, 1], "oak_planks")
    .is(26, [10, 1, 1], "note_block")
    .is(26, [8, 1, 3], "sticky_piston[extended=false]")
    .horizon(80);
    for (x, block) in [(6, "stone"), (8, "oak_planks"), (10, "note_block")] {
        fan = fan
            .row([x, 1, 4], "dust")
            .row([x, 1, 3], "sticky:north")
            .row([x, 1, 2], block);
    }
    let held = "sticky_piston[facing=west,extended=true]";
    let arm = "piston_head[facing=west,type=sticky]";
    vec![
        Draft::new(
            "instant_inverter_chain",
            "pistons",
            "Three stages in no time",
            [9, 4, 6],
        )
        .doc(
            "Letting go of a lever pulls back a redstone block, which lets a second piston pull back \
             another, which lets a third uncover a step of dust: a falling edge becomes a rising \
             one, three pistons later, on the same tick.",
        )
        .tags(&["piston", "dust", "instant-wire", "zero-tick"])
        .row([0, 1, 1], "lever dust stone stone")
        .row([1, 2, 1], "stone dust dust[power=0] lamp")
        .col(
            [1, 2, 2],
            "piston_head[facing=north,type=sticky] sticky_piston[facing=north,extended=true]",
        )
        .row(
            [1, 2, 4],
            &format!("rs {arm} {held} rs {arm} {held} lever[face=wall,facing=east,powered=true]"),
        )
        .click([0, 1, 1], &[2])
        .click([7, 2, 4], &[10, 30])
        .is(10, [4, 2, 1], "redstone_lamp[lit=false]")
        .is(11, [4, 2, 1], "redstone_lamp[lit=true]")
        .is(50, [4, 2, 1], "redstone_lamp[lit=false]")
        .horizon(50),
        Draft::new(
            "instant_repeater_long_line",
            "pistons",
            "Instant repeater between long lines",
            [29, 3, 3],
        )
        .doc(
            "Fourteen dust, a piston holding a redstone block, ten more dust. Switched off, the \
             whole line dies on one tick, further than any dust reaches; switched on, the far half \
             waits for the block to land.",
        )
        .tags(&["piston", "dust", "instant-wire"])
        .row([0, 1, 1], "lever[face=floor,powered=true] dust*14")
        .row(
            [15, 1, 1],
            "sticky_piston[facing=east,extended=true] piston_head[facing=east,type=sticky] rs \
             dust*9 lamp",
        )
        .click([0, 1, 1], &[4, 20, 40])
        .is(4, [26, 1, 1], &wire(7))
        .is(5, [26, 1, 1], &wire(0))
        .is(21, [14, 1, 1], &wire(2))
        .is(21, [18, 1, 1], &wire(0))
        .is(24, [26, 1, 1], &wire(7))
        .horizon(56),
        hears,
        fan,
    ]
}

// ---------------------------------------------------------------------------
// Door parts
// ---------------------------------------------------------------------------

/// Four plain pistons round a three by three ring with a gap in one corner.
/// Fired in this order they pass the gap round, and every block moves one on.
fn ring(plot: Draft, tiles: [&str; 7], laps: u64) -> Draft {
    // Clockwise from the north-west corner; the gap is the north-east one.
    let cells = [
        [2, 1, 2],
        [3, 1, 2],
        [4, 1, 3],
        [4, 1, 4],
        [3, 1, 4],
        [2, 1, 4],
        [2, 1, 3],
    ];
    let mut plot = plot
        .row([1, 1, 2], "piston:east")
        .row([2, 1, 5], "piston:north")
        .row([5, 1, 4], "piston:west")
        .row([4, 1, 1], "piston:south");
    for (cell, tile) in cells.into_iter().zip(tiles) {
        plot = plot.row(cell, tile);
    }
    for lap in 0..laps {
        for (turn, piston) in [[1, 1, 2], [2, 1, 5], [5, 1, 4], [4, 1, 1]]
            .into_iter()
            .enumerate()
        {
            let tick = 4 + 32 * lap + 8 * turn as u64;
            plot = plot.pulse(tick, add(piston, [0, 1, 0]), 3);
        }
    }
    plot
}

fn door_parts() -> Vec<Draft> {
    let leaf = |plot: Draft| {
        plot.row([2, 1, 1], "obsidian*6")
            .row([0, 2, 1], "wlever:west sticky:east slime_block*2")
            .row([2, 3, 1], "slime_block*2")
            .row([6, 2, 1], "honey_block*2 sticky:west wlever:east")
            .row([6, 3, 1], "honey_block*2")
    };
    vec![
        leaf(Draft::new(
            "door_slime_honey_curtain",
            "machines",
            "Curtain of slime and honey",
            [10, 5, 3],
        ))
        .doc(
            "Two leaves, one slime and one honey, close until they touch. Either can open again \
             without the other, because they do not stick.",
        )
        .tags(&["piston", "slime", "honey", "door"])
        .click([0, 2, 1], &[4, 20, 36, 60])
        .click([9, 2, 1], &[4, 28, 44, 60])
        .is(19, [4, 2, 1], "slime_block")
        .is(19, [5, 2, 1], "honey_block")
        .is(27, [4, 2, 1], "air")
        .is(27, [5, 2, 1], "honey_block")
        .is(72, [4, 2, 1], "air")
        .is(72, [5, 2, 1], "air")
        .horizon(72),
        ring(
            Draft::new(
                "door_feed_tape_ring",
                "machines",
                "Feed tape",
                [7, 3, 7],
            )
            .doc(
                "Four pistons in turn push a ring of seven blocks round by one place a lap, passing \
                 one gap along. The tape inside every combination door.",
            )
            .tags(&["piston", "feed-tape", "door"]),
            [
                "stone",
                "oak_planks",
                "target",
                "note_block",
                "glass",
                "waxed_copper_bulb[lit=true]",
                "white_glazed_terracotta",
            ],
            3,
        )
        .is(108, [2, 1, 2], "glass")
        .is(108, [3, 1, 2], "waxed_copper_bulb[lit=true]")
        .is(108, [4, 1, 2], "air")
        .is(108, [4, 1, 4], "stone")
        .horizon(108),
        Draft::new(
            "door_flush_sidestep_sand",
            "machines",
            "Flush block steps aside",
            [7, 5, 7],
        )
        .doc(
            "A flush wall block is pulled back, then pushed sideways out of the way, and the same \
             in reverse. Sand above falls into the hole meanwhile, and the returning block pushes \
             it out of the front.",
        )
        .tags(&["piston", "door", "falling-block"])
        .row([3, 1, 2], "stone")
        .row([3, 2, 2], "sand")
        .col(
            [3, 1, 3],
            "piston_head[facing=north,type=sticky] sticky_piston[facing=north,extended=true] \
             lever[face=wall,facing=south,powered=true]",
        )
        .row([1, 1, 3], "wlever:west sticky:east")
        .click([3, 1, 5], &[4, 34])
        .click([1, 1, 3], &[12, 24])
        .is(22, [3, 1, 2], "sand")
        .is(22, [4, 1, 3], "stone")
        .is(50, [3, 1, 2], "stone")
        .is(50, [3, 1, 1], "sand")
        .horizon(50),
        Draft::new(
            "door_slime_floor_takes_piston",
            "machines",
            "Slime floor takes the piston along",
            [10, 6, 7],
        )
        .doc(
            "A piston lowers a two by two floor on slime, and a second slides it aside and back. On \
             the way up the slime takes the slide piston along: retracted, it is a block like any \
             other. This is why a door keeps its slime off its pistons.",
        )
        .tags(&["piston", "slime", "door"])
        .as_authored()
        .row([3, 1, 1], "lever[face=floor,powered=true]")
        .up(
            [3, 1, 2],
            "sticky_piston[facing=up,extended=true] piston_head[facing=up,type=sticky]",
        )
        .row([3, 3, 2], "slime_block*2")
        .row([3, 3, 3], "slime_block*2")
        .row([3, 4, 2], "oak_planks*2")
        .row([3, 4, 3], "oak_planks*2")
        .row([2, 2, 3], "sticky:east")
        .click([3, 1, 1], &[4, 44])
        .pulse(14, [2, 1, 3], 16)
        .is(28, [5, 3, 3], "oak_planks")
        .is(42, [2, 2, 3], STICKY_IN)
        .is(60, [2, 2, 3], "air")
        .is(60, [2, 3, 3], STICKY_IN)
        .horizon(60),
    ]
}

// ---------------------------------------------------------------------------
// Shulker box loaders and unloaders
// ---------------------------------------------------------------------------

fn shulkers() -> Vec<Draft> {
    let shovels: Vec<(u8, &str, u8)> = (0..8).map(|slot| (slot, "wooden_shovel", 1)).collect();
    vec![
        Draft::new(
            "shulker_feed_and_drain",
            "containers",
            "Shulker: filled and emptied at once",
            [6, 6, 3],
        )
        .doc(
            "One hopper fills a shulker box while another empties it. The comparator beside it sees \
             it stay lit while items pass through, and go dark when the last one has left.",
        )
        .tags(&["shulker", "hopper", "comparator"])
        .as_authored()
        .up(
            [1, 1, 1],
            "barrel hopper[facing=down,enabled=true] white_shulker_box[facing=up] \
             hopper[facing=down,enabled=true]",
        )
        .items([1, 1, 1], &[])
        .items([1, 2, 1], &[])
        .items([1, 3, 1], &[])
        .items([1, 4, 1], &[])
        .row([2, 2, 1], "stone*3")
        .row([2, 3, 1], "comp:east dust lamp")
        .insert(4, [1, 4, 1], 0, "stone", 6)
        .insert(4, [1, 3, 1], 0, "diamond", 1)
        .insert(4, [1, 3, 1], 26, "emerald", 2)
        .is(60, [4, 3, 1], "redstone_lamp[lit=true]")
        .is(110, [4, 3, 1], "redstone_lamp[lit=false]")
        .check(
            r#"{"tick":110,"expect":"items","region":[[1,1,1],[1,1,1]],"items":{"minecraft:diamond":1,"minecraft:emerald":2,"minecraft:stone":6}}"#,
        )
        .horizon(110),
        Draft::new(
            "shulker_every_face_open",
            "containers",
            "Shulker: every face takes items",
            [9, 4, 4],
        )
        .doc(
            "Hoppers push into a shulker box through its lid, and pull out through it too, whichever \
             way it faces and with no room for the lid to open.",
        )
        .tags(&["shulker", "hopper"])
        .as_authored()
        .up([1, 1, 1], "red_shulker_box[facing=up] hopper[facing=down,enabled=true]")
        .row(
            [3, 1, 1],
            "hopper[facing=east,enabled=true] blue_shulker_box[facing=west]",
        )
        .up(
            [7, 1, 1],
            "hopper[facing=south,enabled=true] white_shulker_box[facing=down] stone",
        )
        .row([7, 1, 2], "barrel")
        .items([1, 1, 1], &[])
        .items([1, 2, 1], &[])
        .items([3, 1, 1], &[])
        .items([4, 1, 1], &[])
        .items([7, 1, 1], &[])
        .items([7, 2, 1], &[])
        .items([7, 1, 2], &[])
        .insert(4, [1, 2, 1], 0, "stone", 3)
        .insert(4, [3, 1, 1], 0, "stone", 3)
        .insert(4, [7, 2, 1], 13, "stone", 3)
        .check(
            r#"{"tick":50,"expect":"items","region":[[1,1,1],[1,1,1]],"items":{"minecraft:stone":3}}"#,
        )
        .check(
            r#"{"tick":50,"expect":"items","region":[[4,1,1],[4,1,1]],"items":{"minecraft:stone":3}}"#,
        )
        .check(
            r#"{"tick":50,"expect":"items","region":[[7,1,2],[7,1,2]],"items":{"minecraft:stone":3}}"#,
        )
        .horizon(50),
        Draft::new(
            "shulker_loader_threshold",
            "containers",
            "Shulker: loader stops at a level",
            [8, 5, 6],
        )
        .doc(
            "A comparator less a reference of one locks the loading hopper as soon as the box reads \
             two, with shovels still waiting. How many got in depends on every delay in the loop.",
        )
        .tags(&["shulker", "hopper", "comparator", "containers"])
        .as_authored()
        .row([1, 1, 2], "white_shulker_box[facing=up] comp:east:sub dust")
        .row([2, 1, 3], "comparator[facing=south,mode=compare,powered=true]")
        .nbt([2, 1, 3], "{OutputSignal:1}")
        .row([2, 1, 4], "composter[level=1]")
        .row([1, 2, 2], "hopper[facing=down,enabled=true]")
        .row([1, 3, 2], "barrel")
        .items([1, 1, 2], &[])
        .items([1, 2, 2], &[])
        .items([1, 3, 2], &[])
        // A repeater makes full strength of it, and the dust climbs to the hopper.
        .row([3, 1, 1], "rep:north")
        .row([1, 1, 0], "stone*3")
        .row([1, 2, 0], "dust*3")
        .row([1, 1, 1], "stone")
        .row([1, 2, 1], "dust")
        .insert(4, [1, 3, 2], 0, "wooden_shovel", 1)
        .insert(4, [1, 3, 2], 1, "wooden_shovel", 1)
        .insert(4, [1, 3, 2], 2, "wooden_shovel", 1)
        .insert(4, [1, 3, 2], 3, "wooden_shovel", 1)
        .insert(4, [1, 3, 2], 4, "wooden_shovel", 1)
        .insert(4, [1, 3, 2], 5, "wooden_shovel", 1)
        .horizon(80),
        Draft::new(
            "shulker_break_mid_unload",
            "containers",
            "Shulker: broken half unloaded",
            [6, 6, 6],
        )
        .doc(
            "A piston breaks a shulker box while a hopper is still emptying it. What the hopper had \
             not taken leaves inside the dropped box, which the same hopper line then collects.",
        )
        .tags(&["shulker", "piston", "hopper", "seed"])
        .seed(6001)
        .as_authored()
        .up(
            [2, 1, 2],
            "barrel hopper[facing=down,enabled=false] white_shulker_box[facing=up] glass",
        )
        .row([1, 2, 2], "rs")
        .items([2, 1, 2], &[])
        .items([2, 2, 2], &[])
        .items([2, 3, 2], &shovels)
        .row([2, 3, 1], "piston:south")
        .row([1, 3, 2], "glass . glass")
        .row([1, 3, 3], "glass . glass")
        .row([2, 3, 4], "glass")
        .row([2, 4, 3], "glass")
        .row([2, 2, 3], "hopper[facing=north,enabled=true]")
        .items([2, 2, 3], &[])
        .dig(4, [1, 2, 2])
        .pulse(26, [2, 4, 1], 6)
        .watch_fields(&["blocks", "inventories"])
        .check(
            r#"{"tick":90,"expect":"items","region":[[2,1,2],[2,1,2]],"items":{"minecraft:wooden_shovel":3,"minecraft:white_shulker_box":1}}"#,
        )
        .horizon(90),
        Draft::new(
            "shulker_cart_unloader",
            "containers",
            "Shulker: emptied by a cart",
            [6, 4, 4],
        )
        .doc(
            "A hopper minecart parked under a shulker box takes an item every tick, and the hopper under \
             the cart's rail empties the cart in turn, one item every eight.",
        )
        .tags(&["shulker", "hopper", "minecart"])
        .as_authored()
        // Locked until the test starts: an idle hopper under a cart draws from the world random
        // on every tick, which would shift every seeded plot in the world.
        .row([1, 1, 1], "stone hopper[facing=south,enabled=false] stone")
        .row([2, 1, 0], "rs")
        .dig(4, [2, 1, 0])
        .row([2, 1, 2], "barrel")
        .row([1, 2, 1], "rail[shape=east_west]*3")
        .row([2, 3, 1], "white_shulker_box[facing=up]")
        .items([2, 1, 1], &[])
        .items([2, 1, 2], &[])
        .items([2, 3, 1], &[])
        .entity(
            [2.5, 2.0625, 1.5],
            &format!(r#"{{id:"minecraft:hopper_minecart",{CART_REST},Enabled:1b}}"#),
        )
        .insert(4, [2, 3, 1], 0, "stone", 10)
        .insert(4, [2, 3, 1], 9, "diamond", 2)
        .watch_fields(&["blocks", "inventories", "carts"])
        .check(r#"{"tick":20,"expect":"items","region":[[2,3,1],[2,3,1]],"items":{}}"#)
        .check(
            r#"{"tick":120,"expect":"items","region":[[2,1,2],[2,1,2]],"items":{"minecraft:stone":10,"minecraft:diamond":2}}"#,
        )
        .horizon(120),
        Draft::new(
            "rng_hopper_under_cart",
            "containers",
            "Seeded RNG: a hopper under a cart",
            [8, 4, 5],
        )
        .doc(
            "A hopper that finds container minecarts above it draws from the world random to choose \
             one, on every tick, even with one empty cart to choose from. The dropper's slots show it. \
             The hopper is locked before and after, or it would shift every other seeded plot.",
        )
        .tags(&["rng", "seed", "hopper", "minecart", "dropper"])
        .seed(6002)
        .as_authored()
        .row([1, 1, 1], "stone hopper[facing=south,enabled=false] stone")
        .row([2, 1, 0], "rs")
        .row([1, 2, 1], "rail[shape=east_west]*3")
        .items([2, 1, 1], &[])
        .row([2, 1, 2], "barrel")
        .items([2, 1, 2], &[])
        .entity(
            [2.5, 2.0625, 1.5],
            &format!(r#"{{id:"minecraft:chest_minecart",{CART_REST}}}"#),
        )
        .row([4, 1, 3], "lever dropper:east barrel")
        .items([5, 1, 3], &NINE)
        .items([6, 1, 3], &[])
        .dig(4, [2, 1, 0])
        .click([4, 1, 3], &[10, 14, 18, 22, 26, 30, 34, 38, 42, 46])
        .place(56, [2, 1, 0], "rs")
        .watch_fields(&["blocks", "inventories"])
        .horizon(60),
    ]
}

// ---------------------------------------------------------------------------
// Hopper sorters
// ---------------------------------------------------------------------------

/// One slice of the classic overflow-proof sorter in the plane `z`, holding
/// `count` of `item`. The feed line runs over it at y 4.
fn slice(plot: Draft, z: i32, item: &str, count: u8, unlocked: bool) -> Draft {
    plot.row([2, 3, z], "hopper:east comp:east dust*2")
        .items(
            [2, 3, z],
            &[
                (0, item, count),
                (1, "stick", 1),
                (2, "feather", 1),
                (3, "flint", 1),
                (4, "coal", 1),
            ],
        )
        .row(
            [2, 2, z],
            &format!("hopper[facing=down,enabled={unlocked}] stone*3 dust"),
        )
        .row([2, 1, z], "barrel wtorch:west stone rep:west:1 stone")
}

fn sorters() -> Vec<Draft> {
    let mut tiled = Draft::new(
        "sorter_tiled_slices",
        "containers",
        "Sorter slices side by side",
        [8, 6, 6],
    )
    .doc(
        "Three filter slices with no space between them. Three on one slice's dust reaches the next \
         as two, which is what it shows anyway, so no slice opens its neighbour's drain.",
    )
    .tags(&["hopper", "comparator", "sorter", "containers"])
    .col([2, 4, 0], "hopper:south*4 barrel")
    .items([2, 4, 4], &[])
    .horizon(170);
    for z in 0..4 {
        tiled = tiled.items([2, 4, z], &[]);
    }
    for (z, item) in [(1, "diamond"), (2, "emerald"), (3, "redstone")] {
        tiled = slice(tiled, z, item, 41, false)
            .items([2, 2, z], &[])
            .items([2, 1, z], &[]);
    }
    for (slot, item, count) in [
        (0, "emerald", 3),
        (1, "diamond", 3),
        (2, "cobblestone", 2),
        (3, "redstone", 2),
    ] {
        tiled = tiled.insert(4, [2, 4, 0], slot, item, count);
    }
    for (z, item) in [(1, "diamond"), (2, "emerald")] {
        tiled = holds(tiled, 170, [2, 1, z], &[(item, 2)]);
    }
    let tiled = holds(tiled, 170, [2, 4, 4], &[("cobblestone", 2)]);

    let full: Vec<(u8, &str, u8)> = (0..27).map(|slot| (slot, "diamond", 64)).collect();
    let overflow = slice(
        Draft::new(
            "sorter_full_slice_overflows",
            "containers",
            "Sorter: slice full",
            [8, 6, 3],
        )
        .doc(
            "The slice's chest and drain are full. Its filter takes four more diamonds, up to a \
             stack, and every one after that goes past into the overflow barrel.",
        )
        .tags(&["hopper", "comparator", "sorter", "containers"]),
        1,
        "diamond",
        60,
        true,
    )
    .row([1, 4, 1], "hopper:east hopper:east barrel")
    .items([1, 4, 1], &[])
    .items([2, 4, 1], &[])
    .items([3, 4, 1], &[])
    .items([2, 1, 1], &full)
    .items([2, 2, 1], &full[..5])
    .insert(4, [1, 4, 1], 0, "diamond", 7)
    .insert(4, [1, 4, 1], 1, "cobblestone", 2)
    .horizon(120);
    let overflow = holds(
        overflow,
        120,
        [3, 4, 1],
        &[("diamond", 3), ("cobblestone", 2)],
    );

    let mut race = Draft::new(
        "sorter_cart_and_hopper_speeds",
        "containers",
        "Two speeds of unloading",
        [9, 4, 4],
    )
    .doc(
        "A hopper under one barrel and a hopper minecart under another. The cart takes an item every \
         tick until its five slots are full, the hopper one every eight. Both comparators show it.",
    )
    .tags(&["hopper", "minecart", "comparator", "containers"])
    .as_authored()
    .row([1, 1, 1], "hopper[facing=south,enabled=true]")
    .row([1, 1, 2], "barrel")
    .row([5, 1, 1], "stone rail[shape=east_west] stone*2")
    .row([2, 1, 1], "stone*2")
    .items([1, 1, 1], &[])
    .items([1, 1, 2], &[])
    .entity(
        [6.5, 1.0625, 1.5],
        &format!(r#"{{id:"minecraft:hopper_minecart",{CART_REST},Enabled:1b}}"#),
    )
    .watch_fields(&["blocks", "signals", "inventories", "carts"])
    .horizon(130);
    for x in [1, 6] {
        race = race
            .row([x, 2, 1], "barrel comp:east dust")
            .items([x, 2, 1], &[]);
        for slot in 0..12 {
            race = race.insert(4, [x, 2, 1], slot, "wooden_shovel", 1);
        }
    }
    let race = holds(race, 12, [6, 2, 1], &[("wooden_shovel", 7)]);
    let race = holds(race, 12, [1, 2, 1], &[("wooden_shovel", 11)]);
    let race = holds(race, 130, [1, 1, 2], &[("wooden_shovel", 12)]);

    let merge = Draft::new(
        "sorter_double_speed_merge",
        "containers",
        "Two in, two out",
        [8, 5, 5],
    )
    .doc(
        "One hopper is fed twice, by a hopper pushing from the side and by the barrel it sits under, \
         and drained twice, pushing east while another pulls from below. The lower hopper ticks after \
         it here, and takes the first item in the very tick it arrives.",
    )
    .tags(&["hopper", "containers", "update-order", "timing"])
    .row([1, 3, 2], "barrel")
    .row([1, 2, 2], "hopper:east hopper:east barrel")
    .row([2, 3, 2], "barrel")
    .row([2, 1, 2], "hopper:south")
    .row([2, 1, 3], "barrel")
    .items([1, 3, 2], &[])
    .items([1, 2, 2], &[])
    .items([2, 2, 2], &[])
    .items([3, 2, 2], &[])
    .items([2, 3, 2], &[])
    .items([2, 1, 2], &[])
    .items([2, 1, 3], &[])
    .insert(4, [1, 3, 2], 0, "iron_ingot", 6)
    .insert(4, [2, 3, 2], 0, "gold_ingot", 6)
    .horizon(120);
    let merge = holds(merge, 120, [3, 2, 2], &[("iron_ingot", 5)]);
    let merge = holds(
        merge,
        120,
        [2, 1, 3],
        &[("gold_ingot", 6), ("iron_ingot", 1)],
    );
    vec![tiled, overflow, merge, race]
}

// ---------------------------------------------------------------------------
// Copper bulb registers
// ---------------------------------------------------------------------------

fn bulbs() -> Vec<Draft> {
    // Clocked by a lever through an observer; one new bulb is laid before each clock.
    let mut tape = Draft::new(
        "bulb_tape_shift_register",
        "composites",
        "Shift register of moving bulbs",
        [12, 2, 6],
    )
    .doc(
        "An observer on a lever fires a piston that pushes a row of copper bulbs one along. A bulb \
         keeps its light while it moves, so the row is a shift register, read by a comparator on \
         every other cell.",
    )
    .tags(&["copper-bulb", "observer", "piston", "comparator", "memory"])
    .row([2, 1, 1], "piston:east")
    .col([2, 1, 2], "dust obs:north lever")
    .horizon(100);
    for x in [4, 6, 8] {
        tape = tape.col([x, 1, 2], "comp:south lamp");
    }
    for (beat, lit) in [true, false, true, true, false].into_iter().enumerate() {
        let tick = 4 + 18 * beat as u64;
        tape = tape
            .place(tick, [3, 1, 1], &format!("{BULB}[lit={lit}]"))
            .click([2, 1, 4], &[tick + 2]);
    }
    for (x, lit) in [(4, false), (5, true), (6, true), (7, false), (8, true)] {
        tape = tape.is(100, [x, 1, 1], &format!("{BULB}[lit={lit}]"));
    }
    let lit = "waxed_copper_bulb[lit=true]";
    vec![
        Draft::new(
            "bulb_observer_ripple",
            "misc",
            "Bulbs chained by observers",
            [9, 2, 3],
        )
        .doc(
            "Each observer watches a copper bulb and feeds the next. A pulse changes a bulb twice, but \
             the observer is still busy with the first change and answers once. So every stage after \
             the first flips on both edges of the lever: a carry chain, not a divider.",
        )
        .tags(&["copper-bulb", "observer", "counter"])
        .as_authored()
        .row(
            [0, 1, 1],
            &format!("lever {BULB} obs:east {BULB} obs:east {BULB} obs:east {BULB}"),
        )
        .click([0, 1, 1], &[4, 24, 44, 64, 84, 104])
        .is(22, [1, 1, 1], "waxed_copper_bulb[lit=true]")
        .is(22, [7, 1, 1], "waxed_copper_bulb[lit=true]")
        .is(42, [1, 1, 1], "waxed_copper_bulb[lit=true]")
        .is(42, [7, 1, 1], "waxed_copper_bulb[lit=false]")
        .is(62, [1, 1, 1], "waxed_copper_bulb[lit=false]")
        .is(62, [7, 1, 1], "waxed_copper_bulb[lit=true]")
        .horizon(124),
        Draft::new(
            "bulb_moved_onto_power",
            "misc",
            "Bulb pushed onto power",
            [8, 2, 5],
        )
        .doc(
            "A copper bulb pushed up against a redstone block lights where it lands, and pulled \
             away keeps its light. Pushed there again it goes out.",
        )
        .tags(&["copper-bulb", "piston", "comparator"])
        .row([1, 1, 2], &format!("wlever:west sticky:east {BULB}"))
        .row([4, 1, 1], "rs")
        .col([4, 1, 3], "comp:south lamp")
        .click([1, 1, 2], &[4, 16, 28, 40, 52])
        .is(14, [4, 1, 2], "waxed_copper_bulb[lit=true,powered=true]")
        .is(26, [3, 1, 2], "waxed_copper_bulb[lit=true,powered=false]")
        .is(38, [4, 1, 2], "waxed_copper_bulb[lit=false,powered=true]")
        .is(50, [3, 1, 2], "waxed_copper_bulb[lit=false,powered=false]")
        .horizon(66),
        tape,
        ring(
            Draft::new(
                "bulb_ring_drum",
                "composites",
                "Bulb drum memory",
                [7, 3, 7],
            )
            .doc(
                "Copper bulbs on a feed tape go round past one comparator, which reads the pattern \
                 back a bit a lap: a drum memory.",
            )
            .tags(&["copper-bulb", "piston", "feed-tape", "comparator", "memory"])
            .row([0, 1, 3], "dust comp:west"),
            [lit, BULB, lit, lit, BULB, BULB, lit],
            4,
        )
        .is(3, [0, 1, 3], &wire(15))
        .is(35, [0, 1, 3], &wire(0))
        .is(67, [0, 1, 3], &wire(0))
        .is(99, [0, 1, 3], &wire(15))
        .is(138, [0, 1, 3], &wire(15))
        .horizon(138),
    ]
}

// ---------------------------------------------------------------------------
// Machines set off by, or carrying, entities
// ---------------------------------------------------------------------------

fn crossovers() -> Vec<Draft> {
    let engine = eastbound(1, 1, SLIME, false);
    let wall =
        |plot: Draft, x: i32, z: i32| plot.row([x, 2, z], "obsidian").row([x, 3, z], "obsidian");
    let watching = eastbound(1, 5, SLIME, false);
    let honey = eastbound(1, 1, HONEY, false);
    let detected = eastbound(2, 3, SLIME, false);
    let called = eastbound(3, 2, SLIME, true);
    vec![
        wall(
            wall(
                watching.build(engine.build(flyer(
                    "flyer_arrow_start",
                    "projectiles",
                    "Shot into motion",
                    [13, 10, 7],
                    "An arrow in a target holds its signal for twenty ticks. Straight on the pusher \
                     that is too long: it lets go when nothing is left to tell the rest of the machine. \
                     A target the rear observer watches needs only to change.",
                ))),
                12,
                1,
            ),
            12,
            5,
        )
        .tags(&["slime", "arrow", "target"])
        .row([2, 4, 1], "target")
        .row(watching.go(), "target")
        .arrow(4, [2.5, 9.0, 1.5], [0.0, -1.0, 0.0], None)
        .arrow(4, [0.5, 8.0, 5.5], [0.0, -1.0, 0.0], None)
        .is(20, [2, 3, 1], "piston[extended=true]")
        .is(120, [2, 3, 1], PUSHER_IN)
        .is(120, [3, 3, 1], "air")
        .is(120, [9, 3, 5], PUSHER_IN)
        .horizon(120),
        wall(
            detected.build(flyer(
                "flyer_cart_start",
                "rails",
                "Started by a minecart",
                [13, 5, 10],
                "A minecart crosses a detector rail in view of the machine's rear observer. The rail's \
                 change of state is enough to send it off.",
            )),
            12,
            3,
        )
        .tags(&["slime", "minecart", "detector-rail"])
        .col([1, 2, 1], "stone stone obsidian stone*6")
        .col([1, 3, 0], "stone")
        .col(
            [1, 3, 1],
            "rail[shape=north_south]*2 detector_rail[shape=north_south] \
             rail[shape=north_south]*4 powered_rail[shape=north_south] stone",
        )
        .row([0, 2, 8], "wlever:west")
        .entity(
            [1.5, 3.0625, 8.5],
            &format!(r#"{{id:"minecraft:minecart",{CART_REST}}}"#),
        )
        .click([0, 2, 8], &[4])
        .watch_fields(&["blocks", "carts"])
        .is(20, [3, 3, 3], PUSHER_IN)
        .is(130, [9, 3, 3], PUSHER_IN)
        .horizon(130),
        wall(
            honey.build(flyer(
                "flyer_honey_carries_cart",
                "rails",
                "Minecart rides a honey flyer",
                [13, 6, 3],
                "A minecart stands off the rails on the honey front of a flying machine. Honey drags \
                 it along at every stroke, and it is still aboard at the dock.",
            )),
            12,
            1,
        )
        .tags(&["honey", "minecart"])
        .entity(
            [3.5, 3.9375, 1.5],
            &format!(r#"{{id:"minecraft:minecart",{CART_REST}}}"#),
        )
        .place(4, honey.go(), "obsidian")
        .watch_fields(&["blocks", "carts"])
        .is(100, [9, 3, 1], PUSHER_IN)
        .horizon(100),
        called
            .build(flyer(
                "shuttle_wind_charge_call",
                "projectiles",
                "Shuttle called by a wind charge",
                [14, 6, 5],
                "A wind charge bursting beside the call lever flips it. The hopper at the station \
                 locks, the observer sees that, and the machine leaves.",
            ))
            .tags(&["slime", "wind-charge", "hopper", "lever"])
            .row(
                [0, 3, 2],
                "wlever:west stone hopper[facing=down,enabled=true]",
            )
            .row(called.back(4), "hopper[facing=down,enabled=true] stone")
            .row([0, 1, 2], "stone")
            .wind_charge(4, [0.5, 5.5, 2.5], [0.0, -0.6, 0.0], None)
            .is(20, [0, 3, 2], "lever[powered=true]")
            .is(80, [8, 3, 2], STICKY_IN)
            .horizon(80),
        Draft::new(
            "stand_between_slime_and_honey",
            "entities",
            "Caught in the curtain",
            [10, 6, 3],
        )
        .doc(
            "An armor stand is in the doorway when a slime leaf and a honey leaf close on it, one \
             after the other. Honey only shoves it aside; slime also flings it a block further.",
        )
        .tags(&["piston", "slime", "honey", "armor-stand"])
        .row([2, 1, 1], "obsidian*6")
        .row([0, 2, 1], "wlever:west sticky:east slime_block*2")
        .row([2, 3, 1], "slime_block*2")
        .row([6, 2, 1], "honey_block*2 sticky:west wlever:east")
        .row([6, 3, 1], "honey_block*2")
        .entity([4.5, 2.0, 1.5], STAND)
        .click([0, 2, 1], &[4, 40])
        .click([9, 2, 1], &[20, 40])
        .watch_fields(&["blocks", "bodies"])
        .is(38, [4, 2, 1], "slime_block")
        .is(38, [5, 2, 1], "honey_block")
        .horizon(60),
    ]
}

// ---------------------------------------------------------------------------
// TNT
// ---------------------------------------------------------------------------

/// A sealed obsidian box: no blast gets out of it.
fn vault(id: &str, name: &str, size: [i32; 3], doc: &str) -> Draft {
    let [w, h, d] = size;
    let mut plot = Draft::new(id, "explosions", name, size)
        .doc(doc)
        .tags(&["tnt", "piston"])
        .as_authored();
    for z in 0..d {
        plot = plot
            .row([0, 0, z], &format!("obsidian*{w}"))
            .row([0, h - 1, z], &format!("obsidian*{w}"));
    }
    for y in 1..h - 1 {
        plot = plot
            .row([0, y, 0], &format!("obsidian*{w}"))
            .row([0, y, d - 1], &format!("obsidian*{w}"))
            .col([0, y, 0], &format!("obsidian*{d}"))
            .col([w - 1, y, 0], &format!("obsidian*{d}"));
    }
    plot
}

fn charges() -> Vec<Draft> {
    let bomber = eastbound(1, 2, SLIME, false);
    vec![
        vault(
            "tnt_pushed_onto_power",
            "TNT pushed onto power",
            [9, 6, 5],
            "TNT looks for power when it lands, so a piston that pushes it against a redstone block \
             lights it. Pushed anywhere else it stays a block.",
        )
        .row([2, 1, 1], "piston:east tnt . rs")
        .row([2, 1, 3], "piston:east tnt")
        .pulse(4, [2, 2, 1], 4)
        .pulse(4, [2, 2, 3], 4)
        .is(7, [4, 1, 1], "air")
        .is(70, [4, 1, 3], "tnt")
        .watch_fields(&["blocks"])
        .horizon(70),
        bomber
            .build(vault(
                "flyer_delivers_tnt",
                "Flying machine delivers TNT",
                [13, 6, 5],
                "A flying machine carries a block of TNT on its flank to where a redstone block is \
                 waiting. The charge lights as it arrives and drops off the machine.",
            ))
            .tags(&["slime", "observer", "flying-machine", "slimestone"])
            .row([4, 3, 3], "tnt")
            .row([11, 4, 3], "rs")
            .place(4, bomber.go(), "crying_obsidian")
            .watch_fields(&["blocks"])
            .is(140, [9, 3, 2], PUSHER_IN)
            .is(140, [11, 3, 3], "air")
            .horizon(140),
        vault(
            "tnt_slime_catapult",
            "Lit TNT on a slime catapult",
            [9, 9, 9],
            "Lit TNT lands on a slime block, which a piston then drives upward under it. The seed \
             fixes the hop it starts with, and so the whole flight.",
        )
        .tags(&["slime", "seed", "rng"])
        .seed(303)
        .up([4, 1, 4], "sticky:up slime_block tnt")
        .place(4, [5, 3, 4], "rs")
        .dig(6, [5, 3, 4])
        .pulse(30, [3, 1, 4], 6)
        .watch_fields(&["blocks", "bodies"])
        .horizon(90),
        vault(
            "tnt_dispensed_into_water",
            "TNT dispensed into water",
            [11, 6, 7],
            "A dispenser lights the TNT it throws. Both charges land in running water, drift with \
             it, and go off without breaking anything.",
        )
        .tags(&["dispenser", "water", "seed", "rng"])
        .seed(304)
        .row([1, 1, 3], "obsidian dispenser:east")
        .items([2, 1, 3], &[(0, "tnt", 2)])
        .place(2, [4, 1, 3], "water[level=0]")
        .pulse(40, [2, 2, 3], 2)
        .pulse(52, [2, 2, 3], 2)
        .check(r#"{"tick":60,"expect":"items","region":[[2,1,3],[2,1,3]],"items":{}}"#)
        .is(140, [2, 1, 3], "dispenser")
        .watch_fields(&["blocks", "inventories", "bodies"])
        .horizon(140),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_engine_is_the_one_in_the_module_library() {
        let east = eastbound(1, 1, SLIME, true);
        assert_eq!(east.go(), [0, 3, 1]);
        assert_eq!(east.back(5), [10, 2, 1]);
        assert_eq!(wire(3), "redstone_wire[power=3]");
    }
}
