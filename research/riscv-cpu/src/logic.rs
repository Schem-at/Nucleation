//! Control logic: a sum-of-products array with equal delay on every path, a set/reset latch and
//! a delay line that is exact to the game tick.

use crate::bus::Path;
use crate::contract::{add, neg, BuiltTile, EAST, NORTH, P3, SOUTH, STONE, WEST};

const RAIL: &str = "minecraft:cyan_concrete";
const ROW: &str = "minecraft:purple_concrete";
const LATCH: &str = "minecraft:red_concrete";
const DELAY: &str = "minecraft:yellow_concrete";

/// A term of a product: input name and the value it must have.
pub type Literal = (&'static str, bool);

/// An output that is high when at least one of its products has all its literals true.
#[derive(Clone, Debug)]
pub struct Sum {
    pub name: &'static str,
    pub products: Vec<Vec<Literal>>,
}

impl Sum {
    pub fn new(name: &'static str, products: &[&[Literal]]) -> Self {
        Self {
            name,
            products: products.iter().map(|p| p.to_vec()).collect(),
        }
    }

    fn eval(&self, value: impl Fn(&str) -> bool) -> bool {
        self.products
            .iter()
            .any(|p| p.iter().all(|&(name, want)| value(name) == want))
    }
}

/// Level of the vertical-plane rails; rows run two blocks below.
const RAIL_Y: i32 = 5;
const ROW_Y: i32 = 3;
/// Repeater columns of the rows and repeater lines of the rails.
const ROW_STEP: i32 = 14;
const RAIL_FIRST: i32 = 13;

fn row_segment(x: i32) -> i32 {
    x / ROW_STEP
}

fn rail_segment(z: i32) -> i32 {
    (z + ROW_STEP - RAIL_FIRST) / ROW_STEP
}

/// Build a sum-of-products array.
///
/// Input pins lie on the north edge, 4 blocks apart, driven southwards. Outputs lie on the east
/// edge. Rails carry literals; under every literal a product needs, a torch lights the row when
/// the literal is false. A row that stays dark is a match, and one torch at its end says so.
///
/// Every path from any input to any output takes exactly `latency_gt`.
pub fn pla(name: &str, inputs: &[&'static str], outputs: &[Sum]) -> BuiltTile {
    let mut t = BuiltTile::new(name);
    let products: Vec<(usize, &Vec<Literal>)> = outputs
        .iter()
        .enumerate()
        .flat_map(|(o, sum)| sum.products.iter().map(move |p| (o, p)))
        .collect();
    let used = |lit: Literal| products.iter().any(|(_, p)| p.contains(&lit));

    let mut rails: Vec<(Literal, i32)> = Vec::new();
    for (i, &input) in inputs.iter().enumerate() {
        let x = 4 * i as i32;
        let senses: Vec<bool> = [true, false]
            .into_iter()
            .filter(|&s| used((input, s)))
            .collect();
        assert!(!senses.is_empty(), "{name}: input {input} is not used");
        for (k, &s) in senses.iter().enumerate() {
            rails.push(((input, s), x + 2 * k as i32));
        }
        for dx in 0..2 * senses.len() as i32 - 1 {
            t.dust((x + dx, RAIL_Y, -4), RAIL);
        }
        t.inputs.insert(input.to_string(), vec![(x, RAIL_Y, -4)]);
    }
    let end_x = rails.last().expect("no rails").1 + 1;
    let end_z = 2 * (products.len() as i32 - 1);
    let (columns, lines) = (row_segment(end_x), rail_segment(end_z));
    assert!(
        columns < 4 && lines < 4,
        "{name}: too large for one repeater of compensation"
    );

    for &((_, sense), x) in &rails {
        // Signals entering further east pass fewer row repeaters, so they start later.
        t.repeater((x, RAIL_Y, -3), SOUTH, 1 + row_segment(x + 1) as u8, RAIL);
        if sense {
            t.repeater((x, RAIL_Y, -2), SOUTH, 1, RAIL);
            t.dust((x, RAIL_Y, -1), RAIL);
        } else {
            t.set((x, RAIL_Y, -2), RAIL);
            t.wall_torch((x, RAIL_Y, -1), SOUTH, true);
        }
        for z in 0..=end_z {
            if (z - RAIL_FIRST) % ROW_STEP == 0 {
                t.repeater((x, RAIL_Y, z), SOUTH, 1, RAIL);
            } else {
                t.dust((x, RAIL_Y, z), RAIL);
            }
        }
    }

    let mut first_row = vec![None; outputs.len()];
    for (r, (o, product)) in products.iter().enumerate() {
        let z = 2 * r as i32;
        let taps: Vec<i32> = rails
            .iter()
            .filter(|(lit, _)| product.contains(lit))
            .map(|r| r.1 + 1)
            .collect();
        assert_eq!(
            taps.len(),
            product.len(),
            "{name}: product {product:?} repeats a literal"
        );
        for &x in &taps {
            t.wall_torch((x, RAIL_Y - 1, z), EAST, false);
        }
        for x in taps[0]..=end_x {
            if x % ROW_STEP == 0 {
                t.repeater((x, ROW_Y, z), EAST, 1, ROW);
            } else {
                t.dust((x, ROW_Y, z), ROW);
            }
        }
        t.set((end_x + 1, ROW_Y, z), ROW);
        t.wall_torch((end_x + 2, ROW_Y, z), EAST, true);
        let wait = 1 + (lines - rail_segment(z)) as u8;
        t.repeater((end_x + 3, ROW_Y, z), EAST, wait, ROW);
        t.dust((end_x + 4, ROW_Y, z), ROW);
        match first_row[*o] {
            None => {
                first_row[*o] = Some(z);
                t.repeater((end_x + 5, ROW_Y, z), EAST, 1, ROW);
                t.outputs
                    .insert(outputs[*o].name.to_string(), vec![(end_x + 5, ROW_Y, z)]);
            }
            Some(_) => t.dust((end_x + 4, ROW_Y, z - 1), ROW),
        }
    }
    // Input and literal, rail repeaters, torch and row repeaters, match torch, two outputs.
    let ticks = 2 + columns + lines + 1 + 1 + 1 + 1;
    t.finish(2 * ticks as u32)
}

/// Golden value of every output for the given inputs.
pub fn evaluate(outputs: &[Sum], value: impl Fn(&str) -> bool) -> Vec<bool> {
    outputs.iter().map(|s| s.eval(&value)).collect()
}

/// Address decode and write qualification for the memory map.
///
/// Reads need no decoder: `addr[30]` and `addr[28]` select the region directly at a 4-to-1
/// multiplexer. Writes do, because a store to a wrong place must reach nothing.
pub fn region_decoder() -> (Vec<&'static str>, Vec<Sum>) {
    let high = [("a31", false), ("a29", false)];
    let dmem = [high[0], ("a30", false), high[1], ("a28", true)];
    let mmio = [high[0], ("a30", true), high[1], ("a28", false)];
    let imem = [high[0], ("a30", false), high[1], ("a28", false)];
    let with = |base: &[Literal]| [base, &[("mem_write", true)]].concat();
    (
        vec!["a31", "a30", "a29", "a28", "mem_write"],
        vec![
            Sum::new("sel_imem", &[&imem]),
            Sum::new("sel_dmem", &[&dmem]),
            Sum::new("sel_mmio", &[&mmio]),
            Sum::new("dmem_we", &[&with(&dmem)]),
            Sum::new("mmio_we", &[&with(&mmio)]),
        ],
    )
}

/// `pc_src` = the next instruction is not at PC + 4.
pub fn pc_select() -> (Vec<&'static str>, Vec<Sum>) {
    (
        vec!["is_jal", "is_jalr", "is_branch", "br_taken"],
        vec![Sum::new(
            "pc_src",
            &[
                &[("is_jal", true)],
                &[("is_jalr", true)],
                &[("is_branch", true), ("br_taken", true)],
            ],
        )],
    )
}

/// What the ALU's operands are, and copies of `is_branch`.
///
/// A branch needs the ALU twice. Until `EXEC` it compares `rs1` with `rs2`; `br_taken` is latched
/// then, `again` rises, and it adds PC and immediate for the target. All other instructions keep
/// what the decoder asks for throughout.
pub fn operand_select() -> (Vec<&'static str>, Vec<Sum>) {
    let pick = |name, src| {
        Sum::new(
            name,
            &[
                &[(src, true), ("is_branch", false)],
                &[(src, true), ("again", true)],
            ],
        )
    };
    (
        vec!["src_a", "src_b", "is_branch", "again"],
        vec![
            pick("pick_a_rs1", "src_a"),
            pick("pick_a_pc", "src_a"),
            pick("pick_b_rs2", "src_b"),
            pick("pick_b_imm", "src_b"),
            Sum::new("branch_south", &[&[("is_branch", true)]]),
        ],
    )
}

/// Byte write mask from the two low address bits and the access size (0 byte, 1 half, 2 word).
pub fn write_mask() -> (Vec<&'static str>, Vec<Sum>) {
    const NAMES: [&str; 4] = ["mask0", "mask1", "mask2", "mask3"];
    let lane = |i: usize| {
        let (a0, a1) = (i & 1 == 1, i & 2 == 2);
        Sum::new(
            NAMES[i],
            &[
                &[("size1", true)],
                &[("size0", true), ("a1", a1)],
                &[("size0", false), ("a0", a0), ("a1", a1)],
            ],
        )
    };
    (
        vec!["a0", "a1", "size0", "size1"],
        (0..4).map(lane).collect(),
    )
}

/// Two cross-coupled torches. `set` and `reset` are repeater pins, `q` and `nq` buffered
/// outputs; `q2` repeats `q` for a second reader. These follow `set` even while `reset` is high;
/// `safe` is the state with `reset` winning, 4 gt later. The loop needs a pulse of more than 2 gt to flip;
/// the slow pin repeaters stretch every pulse to at least 8.
pub fn sr_latch(initially_set: bool) -> BuiltTile {
    let mut t = BuiltTile::new("sr_latch");
    t.set((1, 1, 0), LATCH);
    t.wall_torch((2, 1, 0), EAST, initially_set);
    for p in [(3, 1, 0), (4, 1, 0), (4, 1, 1), (4, 1, 2), (3, 1, 2)] {
        t.dust(p, STONE);
    }
    t.set((2, 1, 2), LATCH);
    t.wall_torch((1, 1, 2), WEST, !initially_set);
    for p in [(0, 1, 2), (-1, 1, 2), (-1, 1, 1), (-1, 1, 0), (0, 1, 0)] {
        t.dust(p, STONE);
    }
    t.repeater((5, 1, 1), WEST, 4, STONE);
    t.repeater((-2, 1, 1), EAST, 4, STONE);
    t.repeater((4, 1, -1), NORTH, 1, STONE);
    t.repeater((4, 1, 3), SOUTH, 1, STONE);
    t.repeater((-1, 1, 3), SOUTH, 1, STONE);
    t.repeater((-1, 1, -1), NORTH, 1, STONE);
    t.set((-1, 1, -2), LATCH);
    t.wall_torch((-1, 1, -3), NORTH, initially_set);
    t.repeater((-1, 1, -4), NORTH, 1, STONE);
    for (name, p) in [("set", (5, 1, 1)), ("reset", (-2, 1, 1))] {
        t.inputs.insert(name.into(), vec![p]);
    }
    for (name, p) in [
        ("q", (4, 1, -1)),
        ("q2", (4, 1, 3)),
        ("nq", (-1, 1, 3)),
        ("safe", (-1, 1, -4)),
    ] {
        t.outputs.insert(name.into(), vec![p]);
    }
    t.finish(14)
}

/// A line of repeaters with one output per segment.
///
/// The pin repeater has the longest delay, so even a one-tick input leaves as a full 8 gt
/// pulse. `taps[k]` then appears `segments[0] + … + segments[k−1]` gt after `taps[0]`, and
/// `taps[0]` 10 gt after the pin. The pin faces east, segments are folded to the `fold` side
/// (north or south), taps leave on the other, and a segment is at least 6 gt.
pub fn delay_line(name: &str, segments: &[u32], fold: P3) -> Result<BuiltTile, String> {
    let away = neg(fold);
    let mut t = BuiltTile::new(name);
    t.repeater((-1, 1, 0), EAST, 4, DELAY);
    t.inputs.insert("in".into(), vec![(-1, 1, 0)]);
    t.dust((0, 1, 0), DELAY);
    let mut taps = Vec::new();
    for k in 0..=segments.len() {
        let node: P3 = (4 * k as i32, 1, 0);
        t.repeater(add(node, away), away, 1, DELAY);
        taps.push(add(node, away));
        let Some(&gt) = segments.get(k) else { break };
        // Straight cells hold up to 8 gt each; both legs together must fit the delay.
        let leg = gt.div_ceil(16) as i32 + 2;
        let path = Path::on(node, EAST, DELAY)
            .ahead(2)
            .turn(fold)
            .ahead(leg)
            .turn(EAST)
            .ahead(2)
            .turn(away)
            .ahead(leg - 1);
        path.build(&mut t, gt)
            .map_err(|e| format!("{name} segment {k}: {e}"))?;
        t.dust((node.0 + 4, 1, 0), DELAY);
    }
    t.outputs.insert("taps".into(), taps);
    Ok(t.finish(10 + segments.iter().sum::<u32>()))
}

/// Cells of a coil's rows that can hold a repeater.
const COIL_ROW: i32 = 28;
/// Longest wait of one repeater.
const REPEATER_GT: u32 = 8;

/// A [`delay_line`] folded into rows two blocks apart, `COIL_ROW + 4` blocks wide.
///
/// A segment takes whole rows, so every tap leaves at a turn: to the west or the east, whichever
/// end its last row reaches. The pin faces east at the north-west corner. The timing is that of
/// the straight line: `taps[0]` 10 gt after the pin, the others exact to the tick.
pub fn delay_coil(name: &str, segments: &[u32]) -> Result<BuiltTile, String> {
    let mut t = BuiltTile::new(name);
    let mut taps = Vec::new();
    let mut node: P3 = (0, 1, 0);
    let mut out = WEST;
    t.repeater((-1, 1, -1), EAST, 4, DELAY);
    t.inputs.insert("in".into(), vec![(-1, 1, -1)]);
    t.dust((0, 1, -1), DELAY);
    t.dust(node, DELAY);
    for k in 0..=segments.len() {
        t.repeater(add(node, out), out, 1, DELAY);
        taps.push(add(node, out));
        let Some(&gt) = segments.get(k) else { break };
        let rows = gt.div_ceil(REPEATER_GT * COIL_ROW as u32).max(1);
        let mut path = Path::on(node, SOUTH, DELAY);
        for row in 0..rows {
            path = path.ahead(if row == 0 { 1 } else { 2 });
            path = path.turn(neg(out)).ahead(COIL_ROW);
            out = neg(out);
            if row + 1 < rows {
                path = path.ahead(1).turn(SOUTH);
            }
        }
        path.build(&mut t, gt)
            .map_err(|e| format!("{name} segment {k}: {e}"))?;
        let corner = add(path.pos(), out);
        node = add(corner, SOUTH);
        t.dust(corner, DELAY);
        t.dust(node, DELAY);
    }
    t.outputs.insert("taps".into(), taps);
    Ok(t.finish(10 + segments.iter().sum::<u32>()))
}

/// One signal for two readers. The pin faces east, both outputs leave there, two blocks apart.
pub fn fork() -> BuiltTile {
    let mut t = BuiltTile::new("fork");
    t.repeater((0, 1, 1), EAST, 1, STONE);
    for z in 0..3 {
        t.dust((1, 1, z), STONE);
    }
    t.repeater((2, 1, 0), EAST, 1, STONE);
    t.repeater((2, 1, 2), EAST, 1, STONE);
    t.inputs.insert("in".into(), vec![(0, 1, 1)]);
    t.outputs.insert("out".into(), vec![(2, 1, 0), (2, 1, 2)]);
    t.finish(4)
}
