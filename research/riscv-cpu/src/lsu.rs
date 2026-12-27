//! The load/store unit: steers bytes between the low end of a register and their lane in memory.
//!
//! Both halves are stacked buses flowing south through two shift stages. A stage copies some
//! lanes to a second wall, ramps it by 16 or 32 levels, which is 8 or 16 bits, and joins it back
//! in place of the lanes it replaces.
//!
//! `size` is 0 for a byte, 1 for a halfword and 2 for a word, `a` the two low address bits.
//! Misaligned accesses are undefined.

use std::collections::BTreeMap;
use std::ops::Range;

use crate::assembly::Assembly;
use crate::contract::{add, neg, scale, BuiltTile, EAST, NORTH, P3, SOUTH, UP, WEST};
use crate::logic::{pla, Sum};
use crate::route::Net;
use crate::wall::{Wall, Walls, INVERTED_GT};

/// Level of bit 0. Control logic lies below the walls.
pub const LANE_Y: i32 = 12;
/// Where the control logic starts, under the walls.
const LOGIC: P3 = (-8, 0, 8);

const YES: bool = true;
const NO: bool = false;

pub fn stack(p: P3, bits: Range<i32>) -> Vec<P3> {
    bits.map(|b| add(p, scale(UP, 2 * b))).collect()
}

/// Copy `bits` of `main` by `dy` levels while `NAME.pass` is high, in place of the lanes `gone`,
/// which `NAME.kill` turns off.
fn shift(
    walls: &mut Walls,
    main: Wall,
    name: &str,
    bits: Range<i32>,
    dy: i32,
    gone: Range<i32>,
) -> Wall {
    shift_past(walls, main, name, bits, dy, gone, |main| main)
}

/// As [`shift`]. What `beside` does to `main` happens while the copy walks around it.
fn shift_past(
    walls: &mut Walls,
    main: Wall,
    name: &str,
    bits: Range<i32>,
    dy: i32,
    gone: Range<i32>,
    beside: impl Fn(Wall) -> Wall,
) -> Wall {
    let main = main.ahead(2).open(1);
    let copy = Wall::branch(name, bits, add(main.pos(), EAST), EAST)
        .ahead(3)
        .turn(SOUTH)
        .ahead(6)
        .pass(&format!("{name}.pass"), EAST)
        .ahead(2)
        .ramp(dy)
        .ahead(2)
        .turn(WEST)
        .ahead(3)
        .finish();
    let (_, _, z) = copy.pos();
    walls.add(copy);
    let main = main
        .ahead(4)
        .gate(&format!("{name}.kill"), WEST, gone.collect(), false);
    beside(main.ahead(4)).to(z).ahead(2)
}

/// Invert `bits` of `main` while both `NAME.pass` and `NAME.kill` are high. The parts for that stand
/// on its side `side`.
pub(crate) fn invert_if(
    walls: &mut Walls,
    main: Wall,
    name: &str,
    side: P3,
    bits: Range<i32>,
) -> Wall {
    let flow = main.flow();
    let main = main.ahead(2).open(1);
    let copy = Wall::branch(name, bits.clone(), add(main.pos(), side), side)
        .ahead(2)
        .turn(flow)
        .ahead(4)
        .invert()
        .pass(&format!("{name}.pass"), side)
        .ahead(2)
        .turn(neg(side))
        .ahead(2)
        .finish();
    let (x, _, z) = copy.pos();
    walls.add(copy);
    main.ahead(4)
        .gate(&format!("{name}.kill"), neg(side), bits.collect(), false)
        .to(if flow.0 == 0 { z } else { x })
        .ahead(2)
}

/// `(output, input)` pairs of the finished tile's own wires, from logic outputs to tower pins.
/// Returns the delay of each.
fn wire_up(
    asm: &mut Assembly,
    extra: Vec<(P3, &str)>,
    towers: &[&str],
) -> Result<BTreeMap<String, u32>, String> {
    let mut nets = Vec::new();
    for &name in towers {
        let from = asm
            .tile
            .outputs
            .remove(&format!("logic.{name}"))
            .ok_or(name)?[0];
        let to = asm.tile.inputs.remove(name).ok_or(name)?[0];
        nets.push((name.to_string(), net(from, to, SOUTH)));
    }
    for (from, input) in extra {
        let to = asm
            .tile
            .inputs
            .remove(&format!("logic.{input}"))
            .ok_or(input)?[0];
        nets.push((input.to_string(), net(from, to, SOUTH)));
    }
    // Room to connect the pins that stay outside pins: north of the inputs, east of the outputs.
    let outside = |ports: &BTreeMap<String, Vec<P3>>, d: P3| -> Vec<P3> {
        let logic = ports.iter().filter(|(n, _)| n.starts_with("logic."));
        logic.map(|(_, p)| add(p[0], d)).collect()
    };
    let mut keep = outside(&asm.tile.inputs, NORTH);
    keep.extend(outside(&asm.tile.outputs, EAST));
    let (lo, hi) = asm.tile.bounds();
    let region = (add(lo, (-10, 1, -4)), (hi.0 + 10, LANE_Y + 34, hi.2 + 4));
    let delays = asm.connect(&nets, &keep, region)?;
    Ok(nets.into_iter().map(|n| n.0).zip(delays).collect())
}

/// The slowest wire whose name starts with one of `names`.
fn slowest(wires: &BTreeMap<String, u32>, names: &[&str]) -> u32 {
    let of = |n: &String| names.iter().any(|p| n.starts_with(p));
    wires
        .iter()
        .filter(|(n, _)| of(n))
        .map(|w| *w.1)
        .max()
        .unwrap_or(0)
}

pub fn net(from: P3, to: P3, flow: P3) -> Net {
    Net {
        from,
        to,
        flow,
        group: None,
    }
}

/// Give the ports of the control logic their plain names.
fn expose(asm: &mut Assembly) {
    for ports in [&mut asm.tile.inputs, &mut asm.tile.outputs] {
        let named = std::mem::take(ports);
        ports.extend(
            named
                .into_iter()
                .map(|(n, p)| (n.trim_start_matches("logic.").to_string(), p)),
        );
    }
}

fn group(tile: &mut BuiltTile, output: bool, name: &str, parts: &[&str]) {
    let ports = if output {
        &mut tile.outputs
    } else {
        &mut tile.inputs
    };
    let pins = parts
        .iter()
        .map(|p| ports.remove(*p).unwrap_or_else(|| panic!("no port {p}"))[0])
        .collect();
    ports.insert(name.to_string(), pins);
}

const STORE_IN: [&str; 4] = ["a0", "a1", "size0", "size1"];

fn store_logic() -> Vec<Sum> {
    let byte = [("size0", NO), ("size1", NO)];
    let mut sums = vec![
        Sum::new("byte.pass", &[&byte]),
        Sum::new("byte.kill", &[&byte]),
        Sum::new("half.pass", &[&[("size1", NO)]]),
        Sum::new("half.kill", &[&[("size1", NO)]]),
    ];
    sums.extend(crate::logic::write_mask().1);
    sums
}

/// Register to memory. `out` repeats the byte or halfword in every lane it could be stored to and
/// `mask` says which bytes to write.
///
/// Inputs `data[32]`, `a[2]`, `size[2]`; outputs `out[32]`, `mask[4]`.
pub fn store_aligner() -> Result<BuiltTile, String> {
    let mut asm = Assembly::new("store_aligner");
    let mut walls = Walls::default();
    let start = (0, LANE_Y, 0);
    let main = Wall::branch("data", 0..32, start, SOUTH);
    let main = shift(&mut walls, main, "byte", 0..8, 16, 8..16);
    let main = shift(&mut walls, main, "half", 0..16, 32, 16..32).finish();
    asm.tile
        .outputs
        .insert("out".into(), stack(main.pos(), 0..32));
    walls.add(main);
    let delays = walls.build(&mut asm)?;
    let logic = pla("store_logic", &STORE_IN, &store_logic());
    asm.place(&logic, LOGIC, "logic");
    let wires = wire_up(
        &mut asm,
        Vec::new(),
        &["byte.pass", "byte.kill", "half.pass", "half.kill"],
    )?;
    expose(&mut asm);
    asm.tile.inputs.insert("data".into(), stack(start, 0..32));
    group(&mut asm.tile, false, "a", &["a0", "a1"]);
    group(&mut asm.tile, false, "size", &["size0", "size1"]);
    group(
        &mut asm.tile,
        true,
        "mask",
        &["mask0", "mask1", "mask2", "mask3"],
    );
    let data = delays["data"] + delays["byte"] + delays["half"];
    let control = logic.latency_gt + slowest(&wires, &[""]) + INVERTED_GT + data;
    Ok(asm.finish(control)?.0)
}

/// The shifters of the load aligner have to be set this long before the data comes.
pub const LOAD_LEAD: u32 = 60;

const LOAD_IN: [&str; 7] = ["a0", "a1", "size0", "size1", "unsigned", "b7", "b15"];

fn load_logic() -> Vec<Sum> {
    let byte = [("size0", NO), ("size1", NO)];
    let odd = [byte[0], byte[1], ("a0", YES)];
    let high = [("size1", NO), ("a1", YES)];
    let signed_byte = [byte[0], byte[1], ("unsigned", NO), ("b7", YES)];
    let signed_half = [("size0", YES), ("unsigned", NO), ("b15", YES)];
    vec![
        Sum::new("half.pass", &[&high]),
        Sum::new("half.kill", &[&high]),
        Sum::new("byte.pass", &[&odd]),
        Sum::new("byte.kill", &[&odd]),
        Sum::new("clear_mid", &[&byte]),
        Sum::new("clear_high", &[&[("size1", NO)]]),
        Sum::new("sign_mid", &[&signed_byte]),
        Sum::new("sign_high", &[&signed_byte, &signed_half]),
    ]
}

/// Memory to register: shift the addressed bytes down and extend them.
///
/// Inputs `data[32]`, `a[2]`, `size[2]`, `unsigned`; output `out[32]`. The latency counts from the
/// data, if the others are there [`LOAD_LEAD`] earlier.
pub fn load_aligner() -> Result<BuiltTile, String> {
    let mut asm = Assembly::new("load_aligner");
    let mut walls = Walls::default();
    let start = (0, LANE_Y, 0);
    let main = Wall::branch("data", 0..32, start, SOUTH);
    let main = shift(&mut walls, main, "half", 16..32, -32, 0..16);
    // While the byte walks around, the lanes it does not touch are cleared.
    let clear = |main: Wall| {
        main.gate("clear_high", WEST, (16..32).collect(), false)
            .ahead(6)
            .gate("clear_mid", WEST, (8..16).collect(), false)
            .ahead(6)
    };
    let main = shift_past(&mut walls, main, "byte", 8..16, -16, 0..8, clear);
    // The sign bits leave eastwards, one lane each.
    let mut signs = Vec::new();
    let mut main = main;
    for (name, b) in [("sign7", 7), ("sign15", 15)] {
        main = main.ahead(2).open(1);
        let tap = Wall::branch(name, b..b + 1, add(main.pos(), EAST), EAST)
            .ahead(2)
            .finish();
        signs.push(add(tap.pos(), scale(UP, 2 * b)));
        walls.add(tap);
    }
    let main = main
        .ahead(2)
        .force("sign_mid", WEST, (8..16).collect())
        .ahead(8)
        .force("sign_high", WEST, (16..32).collect())
        .ahead(2)
        .finish();
    asm.tile
        .outputs
        .insert("out".into(), stack(main.pos(), 0..32));
    walls.add(main);
    let delays = walls.build(&mut asm)?;
    let logic = pla("load_logic", &LOAD_IN, &load_logic());
    asm.place(&logic, LOGIC, "logic");
    let wires = wire_up(
        &mut asm,
        vec![(signs[0], "b7"), (signs[1], "b15")],
        &[
            "half.pass",
            "half.kill",
            "byte.pass",
            "byte.kill",
            "clear_mid",
            "clear_high",
            "sign_mid",
            "sign_high",
        ],
    )?;
    expose(&mut asm);
    asm.tile.inputs.insert("data".into(), stack(start, 0..32));
    group(&mut asm.tile, false, "a", &["a0", "a1"]);
    group(&mut asm.tile, false, "size", &["size0", "size1"]);
    let data = delays["data"] + delays["byte"] + delays["half"];
    // The sign goes from the shifted data through the logic to the last towers.
    let sign = slowest(&wires, &["b7", "b15"]) + logic.latency_gt + slowest(&wires, &["sign"]);
    let lead = logic.latency_gt + slowest(&wires, &["half", "byte"]) + INVERTED_GT;
    if lead > LOAD_LEAD {
        return Err(format!(
            "the load aligner needs its controls {lead} gt early"
        ));
    }
    Ok(asm.finish(data + sign + INVERTED_GT)?.0)
}

/// What a store of `data` must put on the memory's data and mask pins; unused lanes count too.
pub fn stored(data: u32, a: u32, size: u32) -> (u32, u32) {
    let (byte, half) = (data & 0xFF, data & 0xFFFF);
    match size {
        0 => (byte * 0x0101_0101, 1 << a),
        1 => (half * 0x0001_0001, 3 << (a & 2)),
        _ => (data, 15),
    }
}

/// What a load from a memory word must return.
pub fn loaded(word: u32, a: u32, size: u32, unsigned: bool) -> u32 {
    match (size, unsigned) {
        (0, true) => word >> (8 * a) & 0xFF,
        (0, false) => (word >> (8 * a)) as u8 as i8 as i32 as u32,
        (1, true) => word >> (8 * (a & 2)) & 0xFFFF,
        (1, false) => (word >> (8 * (a & 2))) as u16 as i16 as i32 as u32,
        _ => word,
    }
}
