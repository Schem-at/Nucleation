//! Expanded minecart and rail physics parity plots for the Vanilla 26.2 oracle.
//!
//! Each plot starts completely at rest for 40 `REST_TICKS` before the first
//! `#act`, uses distinct `x` block cells for multiple authored entities (since
//! `generate::place_entity` keys entity UUIDs on `cell[0]`), and records
//! `blocks`, `signals`, `inventories`, and `carts` (plus `items` when dropped
//! items participate).

use super::generate::Draft;

const REST: &str = "OnGround:0b,Motion:[0.0d,0.0d,0.0d]";
const WATCH: &[&str] = &["blocks", "signals", "inventories", "carts"];
const WATCH_ITEMS: &[&str] = &["blocks", "signals", "inventories", "carts", "items"];

fn cart(kind: &str, more: &str) -> String {
    format!(r#"{{id:"minecraft:{kind}",{REST}{more}}}"#)
}

fn full_stacks(slots: u8) -> String {
    let entries: Vec<String> = (0..slots)
        .map(|slot| format!(r#"{{Slot:{slot}b,id:"minecraft:stone",count:64}}"#))
        .collect();
    format!(",Items:[{}]", entries.join(","))
}

fn plot_with(id: &str, name: &str, size: [i32; 3], doc: &str, watch: &[&str]) -> Draft {
    Draft::new(id, "rails", name, size)
        .doc(doc)
        .tags(&["rail", "minecart"])
        .watch_fields(watch)
}

fn plot(id: &str, name: &str, size: [i32; 3], doc: &str) -> Draft {
    plot_with(id, name, size, doc, WATCH)
}

fn plot_items(id: &str, name: &str, size: [i32; 3], doc: &str) -> Draft {
    plot_with(id, name, size, doc, WATCH_ITEMS)
}

/// All 20 minecart & rail physics parity plots.
pub(super) fn all() -> Vec<Draft> {
    vec![
        curve_turns(),
        s_curve(),
        slope_descend(),
        slope_crest_stall(),
        unpowered_brake_slope(),
        offrail_air_jump(),
        offrail_ice_slide(),
        offrail_water_drag(),
        offrail_soul_sand(),
        activator_hopper_lock(),
        hopper_through_slab(),
        hopper_through_full_block(),
        t_junction_switch(),
        furnace_push(),
        three_car_chain(),
        head_on_collision(),
        detector_comparator_levels(),
        sticky_piston_pull_rail(),
        cactus_break(),
        dispenser_slope_launch(),
    ]
}

/// Plot 1: 90-degree curved rail turns into a detector rail and stone bumper.
fn curve_turns() -> Draft {
    plot(
        "mc_cart_curve_turns",
        "90-degree curve turns",
        [9, 3, 7],
        "A powered launch drives a minecart through three 90-degree curved rails \
         (south_west, north_west, north_east) across a detector rail into a stone bumper.",
    )
    .tags(&["curve"])
    .row([1, 1, 0], "lever")
    .row(
        [0, 1, 1],
        "stone powered_rail[shape=east_west]*2 rail[shape=east_west]*3 rail[shape=south_west]",
    )
    .col(
        [6, 1, 2],
        "rail[shape=north_south]*2 rail[shape=north_west]",
    )
    .row(
        [2, 1, 4],
        "rail[shape=north_east] rail[shape=east_west] detector_rail[shape=east_west] rail[shape=east_west]",
    )
    .row([4, 1, 5], "lamp")
    .col([2, 1, 2], "stone rail[shape=north_south]")
    .entity([1.5, 1.0625, 1.5], &cart("minecart", ""))
    .click([1, 1, 0], &[4])
    .horizon(100)
}

/// Plot 2: S-bend track reversing turn handedness twice with a mid-track powered boost.
fn s_curve() -> Draft {
    plot(
        "mc_cart_s_curve",
        "S-curve with mid boost",
        [13, 3, 6],
        "A minecart navigates an S-bend through all four curve shapes with a permanently \
         powered mid-track booster rail and triggers a detector rail at the end.",
    )
    .tags(&["curve"])
    .row([1, 1, 0], "lever")
    .row([9, 1, 0], "lamp")
    .row(
        [0, 1, 1],
        "stone powered_rail[shape=east_west]*2 rail[shape=south_west]",
    )
    .col([3, 1, 2], "rail[shape=north_south] rail[shape=north_east]")
    .row([5, 0, 3], "rs")
    .row(
        [4, 1, 3],
        "rail[shape=east_west] powered_rail[shape=east_west] rail[shape=east_west] rail[shape=north_west]",
    )
    .col([7, 1, 1], "rail[shape=south_east] rail[shape=north_south]")
    .row(
        [8, 1, 1],
        "rail[shape=east_west] detector_rail[shape=east_west] rail[shape=east_west] stone",
    )
    .entity([1.5, 1.0625, 1.5], &cart("minecart", ""))
    .click([1, 1, 0], &[4])
    .horizon(100)
}

/// Plot 3: Cart released from an elevated flat launch pad down a 3-block descending slope.
fn slope_descend() -> Draft {
    plot(
        "mc_cart_slope_descend",
        "3-block slope descent",
        [13, 6, 4],
        "A cart resting atop a 3-block ramp is launched onto an ascending_west slope, \
         accelerates downhill onto flat track, trips a detector rail, and hits a bumper.",
    )
    .tags(&["slope"])
    .row(
        [0, 1, 1],
        "stone*5 rail[shape=ascending_west] rail[shape=east_west]*3 \
         detector_rail[shape=east_west] rail[shape=east_west]*2 stone",
    )
    .row([0, 2, 1], "stone*4 rail[shape=ascending_west]")
    .row([0, 3, 1], "stone*3 rail[shape=ascending_west]")
    .row(
        [0, 4, 1],
        "stone powered_rail[shape=east_west] rail[shape=east_west]",
    )
    .up([1, 1, 2], "stone*3 lever")
    .row([9, 1, 2], "lamp")
    .entity([1.5, 4.0625, 1.5], &cart("minecart", ""))
    .click([1, 4, 2], &[4])
    .horizon(100)
}

/// Plot 4: Cart launched up a 4-block unpowered slope stalls short of the crest and rolls back.
fn slope_crest_stall() -> Draft {
    plot(
        "mc_cart_slope_crest_stall",
        "Slope stall and rollback",
        [12, 7, 4],
        "Launched with two powered rails up a four-block unpowered slope, the cart runs \
         out of momentum short of the crest, reverses under gravity, and brakes back at the start.",
    )
    .tags(&["slope"])
    .row(
        [0, 1, 1],
        "stone powered_rail[shape=east_west]*2 detector_rail[shape=east_west] \
         rail[shape=ascending_east] stone*6",
    )
    .row([5, 2, 1], "rail[shape=ascending_east] stone*5")
    .row([6, 3, 1], "rail[shape=ascending_east] stone*4")
    .row([7, 4, 1], "rail[shape=ascending_east] stone*3")
    .row([8, 5, 1], "rail[shape=east_west]*2 stone")
    .row([1, 1, 2], "lever . lamp")
    .entity([1.5, 1.0625, 1.5], &cart("minecart", ""))
    .click([1, 1, 2], &[4, 16])
    .horizon(110)
}

/// Plot 5: Unpowered powered_rail on a slope stops a descending cart dead, then releases it when powered.
fn unpowered_brake_slope() -> Draft {
    plot(
        "mc_cart_unpowered_brake_slope",
        "Sloped brake rail",
        [12, 6, 4],
        "A cart rolling down a ramp onto an unpowered sloped powered_rail stops dead despite \
         gravity; powering that rail later launches it downhill without needing a backstop.",
    )
    .tags(&["slope", "brake"])
    .row(
        [0, 1, 1],
        "stone*5 powered_rail[shape=ascending_west] rail[shape=east_west] \
         detector_rail[shape=east_west] rail[shape=east_west]*2 stone",
    )
    .row([0, 2, 1], "stone*4 rail[shape=ascending_west]")
    .row([0, 3, 1], "stone*3 rail[shape=ascending_west]")
    .row(
        [0, 4, 1],
        "stone powered_rail[shape=east_west] rail[shape=east_west]",
    )
    .up([1, 1, 2], "stone*3 lever")
    .row([5, 1, 2], "lever . lamp")
    .entity([1.5, 4.0625, 1.5], &cart("minecart", ""))
    .click([1, 4, 2], &[4])
    .click([5, 1, 2], &[60])
    .is(3, [5, 1, 1], "powered_rail[powered=false]")
    .is(64, [5, 1, 1], "powered_rail[powered=true]")
    .horizon(110)
}

/// Plot 6: Cart launches off an elevated powered rail, flies under gravity, and lands on lower track.
fn offrail_air_jump() -> Draft {
    plot(
        "mc_cart_offrail_air_jump",
        "Off-rail air jump",
        [13, 6, 4],
        "A cart accelerates off the end of an elevated powered rail, arcs through the air \
         under gravity and 0.95 air drag, lands on a lower rail track, and crosses a detector.",
    )
    .tags(&["off-rail", "gravity"])
    .row([0, 1, 1], "stone*5")
    .row([0, 2, 1], "stone*5")
    .row([0, 3, 1], "stone*5")
    .row([0, 4, 1], "stone powered_rail[shape=east_west]*4")
    .up([1, 1, 2], "stone*3 lever")
    .row(
        [7, 1, 1],
        "rail[shape=east_west]*2 detector_rail[shape=east_west] rail[shape=east_west]*2 stone",
    )
    .row([9, 1, 2], "lamp")
    .entity([1.5, 4.0625, 1.5], &cart("minecart", ""))
    .click([1, 4, 2], &[4])
    .horizon(80)
}

/// Plot 7: Three identical launches exiting onto blue_ice, packed_ice, and stone.
fn offrail_ice_slide() -> Draft {
    plot(
        "mc_cart_offrail_ice_slide",
        "Off-rail ice vs stone",
        [13, 3, 7],
        "Three carts launch with identical three-rail runs onto blue_ice, packed_ice, and \
         stone to verify grounded off-rail deceleration across surface frictions.",
    )
    .tags(&["off-rail", "friction"])
    .row([4, 0, 1], "blue_ice*7")
    .row([5, 0, 3], "packed_ice*7")
    .row([6, 0, 5], "stone*7")
    .row([0, 1, 1], "stone powered_rail[shape=east_west]*3")
    .row([1, 1, 3], "stone powered_rail[shape=east_west]*3")
    .row([2, 1, 5], "stone powered_rail[shape=east_west]*3")
    .row([2, 1, 2], "lever")
    .row([3, 1, 4], "lever")
    .entity([1.5, 1.0625, 1.5], &cart("minecart", ""))
    .entity([2.5, 1.0625, 3.5], &cart("minecart", ""))
    .entity([3.5, 1.0625, 5.5], &cart("minecart", ""))
    .click([2, 1, 2], &[4])
    .click([3, 1, 4], &[4])
    .horizon(60)
}

/// Plot 8: Cart launches off an elevated rail into a contained water trough.
fn offrail_water_drag() -> Draft {
    plot(
        "mc_cart_offrail_water_drag",
        "Off-rail water trough",
        [13, 4, 5],
        "A cart leaves an elevated powered rail and plunges into a static water source \
         trough, testing off-rail fluid drag and splash deceleration.",
    )
    .tags(&["off-rail", "fluids"])
    .row([0, 1, 1], "stone*12")
    .row([0, 1, 3], "stone*12")
    .row([0, 1, 2], "stone*4 water[level=0]*7 stone")
    .row([0, 2, 2], "stone powered_rail[shape=east_west]*3")
    .row([1, 2, 3], "lever")
    .entity([1.5, 2.0625, 2.5], &cart("minecart", ""))
    .click([1, 2, 3], &[4])
    .horizon(80)
}

/// Plot 9: Two carts exit rails onto soul_sand (0.875 height) vs honey_block.
fn offrail_soul_sand() -> Draft {
    plot(
        "mc_cart_offrail_soul_sand",
        "Off-rail soul sand & honey",
        [13, 3, 6],
        "Two carts launch with identical three-rail runs onto soul_sand and honey_block \
         surfaces, testing off-rail step-down height and sticky deceleration.",
    )
    .tags(&["off-rail", "friction"])
    .row([4, 0, 1], "soul_sand*7")
    .row([5, 0, 3], "honey_block*7")
    .row([0, 1, 1], "stone powered_rail[shape=east_west]*3")
    .row([1, 1, 3], "stone powered_rail[shape=east_west]*3")
    .row([11, 1, 1], "stone")
    .row([12, 1, 3], "stone")
    .row([2, 1, 2], "lever")
    .entity([1.5, 1.0625, 1.5], &cart("minecart", ""))
    .entity([2.5, 1.0625, 3.5], &cart("minecart", ""))
    .click([2, 1, 2], &[4])
    .horizon(60)
}

/// Plot 10: Hopper cart crosses powered activator rail (locks), skips first item, then unlocks and collects second.
fn activator_hopper_lock() -> Draft {
    plot_items(
        "mc_cart_activator_hopper_lock",
        "Activator locks & unlocks hopper cart",
        [13, 3, 5],
        "A rolling hopper minecart crosses a powered activator rail that locks pickup \
         past the first dropped item, then crosses an unpowered activator rail that \
         re-enables pickup in time to collect the second item.",
    )
    .tags(&["activator", "hopper", "items"])
    .row([4, 0, 2], "rs")
    .row([1, 1, 1], "lever")
    .row(
        [0, 1, 2],
        "stone powered_rail[shape=east_west]*2 rail[shape=east_west] \
         activator_rail[shape=east_west] rail[shape=east_west]*2 \
         activator_rail[shape=east_west] rail[shape=east_west]*3 stone",
    )
    .entity([1.5, 1.0625, 2.5], &cart("hopper_minecart", ""))
    .drop_item(2, [5.5, 1.2, 2.5], "iron_ingot", 1)
    .drop_item(2, [9.5, 1.2, 2.5], "gold_ingot", 1)
    .click([1, 1, 1], &[4])
    .horizon(80)
}

/// Plot 11: Hopper cart rolls under a bottom slab and soul_sand, sucking items through both.
fn hopper_through_slab() -> Draft {
    plot_items(
        "mc_cart_hopper_through_slab",
        "Hopper cart pulls through slab & soul sand",
        [11, 5, 4],
        "A hopper minecart rolls beneath a bottom smooth_stone_slab and a soul_sand block, \
         collecting dropped items resting on top of each.",
    )
    .tags(&["hopper", "items"])
    .row(
        [0, 1, 1],
        "stone powered_rail[shape=east_west]*2 rail[shape=east_west]*6 stone",
    )
    .row([4, 2, 1], "smooth_stone_slab[type=bottom] . . soul_sand")
    .row([1, 1, 2], "lever")
    .entity([1.5, 1.0625, 1.5], &cart("hopper_minecart", ""))
    .drop_item(2, [4.5, 2.6, 1.5], "emerald", 1)
    .drop_item(2, [7.5, 2.95, 1.5], "diamond", 1)
    .click([1, 1, 2], &[10])
    .horizon(70)
}

/// Plot 12: Hopper cart pulls dropped items through a full solid stone block.
fn hopper_through_full_block() -> Draft {
    plot_items(
        "mc_cart_hopper_through_full_block",
        "Hopper cart pulls through full stone",
        [10, 5, 5],
        "Unlike a stationary hopper block, a hopper minecart reaches high enough to pull \
         dropped items resting on top of a full solid stone block, then parks on a detector \
         rail read by a comparator.",
    )
    .tags(&["hopper", "items", "comparator"])
    .row(
        [0, 1, 1],
        "stone powered_rail[shape=east_west]*2 rail[shape=east_west]*4 \
         detector_rail[shape=east_west] stone",
    )
    .row([5, 2, 1], "stone")
    .row([1, 1, 2], "lever")
    .col([7, 1, 2], "comp:south dust")
    .entity([1.5, 1.0625, 1.5], &cart("hopper_minecart", ""))
    .drop_item(2, [5.5, 3.05, 1.5], "iron_ingot", 2)
    .click([1, 1, 2], &[10])
    .horizon(70)
}

/// Plot 13: Dispenser fires two carts across a lever-toggled T-junction onto two separate branches.
fn t_junction_switch() -> Draft {
    plot(
        "mc_cart_t_junction_switch",
        "T-junction branch switching",
        [11, 3, 7],
        "Two carts dispensed in sequence cross a T-junction rail. The first continues east \
         while the junction is unpowered; after the lever flips the curve to south_west, \
         the second turns south onto the alternate branch.",
    )
    .tags(&["junction", "dispenser"])
    .row([2, 0, 2], "rs")
    .row([5, 1, 1], "lever . lamp")
    .row(
        [0, 1, 2],
        "lever dispenser:east powered_rail[shape=east_west]*2 rail[shape=east_west] \
         rail[shape=south_east] rail[shape=east_west] detector_rail[shape=east_west] \
         rail[shape=east_west] stone",
    )
    .col(
        [5, 1, 3],
        "rail[shape=north_south] detector_rail[shape=north_south] rail[shape=north_south] stone",
    )
    .row([6, 1, 4], "lamp")
    .items([1, 1, 2], &[(0, "minecart", 2)])
    .click([0, 1, 2], &[4, 10, 34, 40])
    .click([5, 1, 1], &[28])
    .is(3, [5, 1, 2], "rail[shape=south_east]")
    .is(32, [5, 1, 2], "rail[shape=south_west]")
    .horizon(90)
}

/// Plot 14: Piston shoves an unfuelled furnace minecart onto a powered rail into a parked minecart.
fn furnace_push() -> Draft {
    plot(
        "mc_cart_furnace_push",
        "Piston-launched furnace cart collision",
        [13, 3, 4],
        "A piston shoves a stationary unfuelled furnace minecart onto a live powered rail, \
         driving it into a parked regular minecart down the track into a detector rail.",
    )
    .tags(&["piston", "collision", "furnace-cart"])
    .row([3, 0, 1], "rs")
    .row(
        [0, 1, 1],
        "lever piston:east rail[shape=east_west] powered_rail[shape=east_west] \
         rail[shape=east_west]*5 detector_rail[shape=east_west] rail[shape=east_west] stone",
    )
    .row([9, 1, 2], "lamp")
    .entity(
        [2.5, 1.0625, 1.5],
        &cart("furnace_minecart", ",Fuel:0s,PushX:0.0d,PushZ:0.0d"),
    )
    .entity([6.5, 1.0625, 1.5], &cart("minecart", ""))
    .click([0, 1, 1], &[4])
    .horizon(100)
}

/// Plot 15: Three-cart momentum transfer chain along a straight rail.
fn three_car_chain() -> Draft {
    plot(
        "mc_cart_three_car_chain",
        "Three-cart collision chain",
        [13, 3, 4],
        "A powered rear cart strikes a middle cart at rest, transferring momentum down \
         the line into a front chest cart and sending it over a detector rail.",
    )
    .tags(&["collision"])
    .row(
        [0, 1, 1],
        "stone powered_rail[shape=east_west]*2 rail[shape=east_west]*7 \
         detector_rail[shape=east_west] rail[shape=east_west] stone",
    )
    .row([1, 1, 2], "lever")
    .row([10, 1, 2], "lamp")
    .entity([1.5, 1.0625, 1.5], &cart("minecart", ""))
    .entity([5.5, 1.0625, 1.5], &cart("minecart", ""))
    .entity([7.5, 1.0625, 1.5], &cart("chest_minecart", ""))
    .click([1, 1, 2], &[4])
    .horizon(110)
}

/// Plot 16: Two carts launched toward each other collide head-on and rebound.
fn head_on_collision() -> Draft {
    plot(
        "mc_cart_head_on_collision",
        "Head-on cart collision",
        [13, 3, 4],
        "Two minecarts launched simultaneously from opposite powered rails collide head-on \
         near the center detector rail, rebound, and brake on the unpowered launch rails.",
    )
    .tags(&["collision"])
    .row(
        [0, 1, 1],
        "stone powered_rail[shape=east_west]*2 rail[shape=east_west]*3 \
         detector_rail[shape=east_west] rail[shape=east_west]*3 \
         powered_rail[shape=east_west]*2 stone",
    )
    .row([1, 1, 2], "lever")
    .row([6, 1, 2], "lamp")
    .row([11, 1, 2], "lever")
    .entity([1.5, 1.0625, 1.5], &cart("minecart", ""))
    .entity([11.5, 1.0625, 1.5], &cart("minecart", ""))
    .click([1, 1, 2], &[4, 14])
    .click([11, 1, 2], &[4, 14])
    .horizon(100)
}

/// Plot 17: Three chest minecarts with different fill levels produce exact comparator strengths 1, 8, and 15.
fn detector_comparator_levels() -> Draft {
    let one = r#",Items:[{Slot:0b,id:"minecraft:stone",count:1}]"#;
    let half = full_stacks(14);
    let full = full_stacks(27);
    let mut draft = plot(
        "mc_cart_detector_comparator_levels",
        "Detector comparator analog levels",
        [13, 3, 6],
        "Three chest minecarts carrying 1 item, 14 full stacks, and 27 full stacks roll \
         onto detector rails; comparators read analog signal strengths 1, 8, and 15.",
    )
    .tags(&["comparator", "analog", "containers"])
    .horizon(60);

    for (x, items, power) in [(1, one, 1u8), (5, half.as_str(), 8), (9, full.as_str(), 15)] {
        draft = draft
            .col(
                [x, 1, 0],
                "stone powered_rail[shape=north_south] rail[shape=north_south] \
                 detector_rail[shape=north_south] stone",
            )
            .row([x - 1, 1, 1], "lever")
            .row([x + 1, 1, 3], "comp:east dust")
            .entity([f64::from(x) + 0.5, 1.0625, 1.5], &cart("chest_minecart", items))
            .click([x - 1, 1, 1], &[4])
            .is(55, [x + 2, 1, 3], &format!("redstone_wire[power={power}]"));
    }
    draft
}

/// Plot 18: Sticky piston pulls the support block out from under a rail, dropping the cart onto a lower track.
fn sticky_piston_pull_rail() -> Draft {
    plot(
        "mc_cart_sticky_piston_pull_rail",
        "Sticky piston drops cart onto lower track",
        [10, 5, 6],
        "A sticky piston extends to grab the stone under an elevated rail, then retracts \
         it, breaking the rail and dropping the minecart onto a live lower powered rail.",
    )
    .tags(&["piston", "gravity"])
    .row([2, 0, 1], "rs")
    .row(
        [1, 1, 1],
        "stone powered_rail[shape=east_west]*2 rail[shape=east_west]*2 \
         detector_rail[shape=east_west] rail[shape=east_west] stone",
    )
    .row([6, 1, 2], "lamp")
    .col([2, 1, 3], "stone*2")
    .row([2, 2, 1], "stone")
    .col([2, 2, 3], "sticky:north lever")
    .row([2, 3, 1], "rail[shape=east_west]")
    .entity([2.5, 3.0625, 1.5], &cart("minecart", ""))
    .click([2, 2, 4], &[4, 12])
    .is(3, [2, 3, 1], "rail")
    .is(20, [2, 3, 1], "air")
    .is(20, [2, 2, 2], "stone")
    .horizon(80)
}

/// Plot 19: Minecart rolls into a cactus and breaks into a dropped minecart item.
fn cactus_break() -> Draft {
    plot_items(
        "mc_cart_cactus_break",
        "Cactus breaks minecart",
        [10, 4, 4],
        "A minecart launched down a rail into a cactus takes contact damage and breaks \
         into a dropped minecart item entity.",
    )
    .tags(&["cactus", "items"])
    .as_authored()
    .row([0, 1, 1], "stone*7 sand")
    .row([1, 1, 2], "stone")
    .row(
        [0, 2, 1],
        "stone powered_rail[shape=east_west]*2 rail[shape=east_west]*4 cactus",
    )
    .row([1, 2, 2], "lever")
    .entity([1.5, 2.0625, 1.5], &cart("minecart", ""))
    .click([1, 2, 2], &[4])
    .horizon(60)
}

/// Plot 20: Dispenser spawns a minecart onto an ascending powered rail, launching it down the slope.
fn dispenser_slope_launch() -> Draft {
    plot(
        "mc_cart_dispenser_slope_launch",
        "Dispenser launches cart on slope",
        [12, 5, 4],
        "A dispenser places a minecart directly onto an ascending powered rail, which \
         immediately launches it downhill onto flat track and across a detector rail.",
    )
    .tags(&["dispenser", "slope"])
    .row(
        [0, 1, 1],
        "stone*2 rs rail[shape=ascending_west] rail[shape=east_west]*3 \
         detector_rail[shape=east_west] rail[shape=east_west]*2 stone",
    )
    .row([7, 1, 2], "lamp")
    .row(
        [0, 2, 1],
        "lever dispenser:east powered_rail[shape=ascending_west]",
    )
    .row([1, 3, 1], "rail[shape=east_west]")
    .items([1, 2, 1], &[(0, "minecart", 1)])
    .click([0, 2, 1], &[4])
    .is(3, [2, 2, 1], "powered_rail[shape=ascending_west,powered=true]")
    .horizon(80)
}
