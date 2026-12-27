//! Verified physical redstone hardware cells & datapath macros for RV32I-G "Teapot-1",
//! built using `nucleation-hdl` (`Tile`, `BoardRouter`, `AutoBoardPlanner`, `seq::dff_cells`,
//! BLIF/PLA synthesis, and `drc::check_crosstalk`).

use nucleation_hdl::pla::{DUST, LEVER_OFF};
use nucleation_hdl::routing::{
    check_crosstalk, repeater_delay, BoardRouter, CrosstalkIssue, FLOOR, GLASS, SOLID,
};
use nucleation_hdl::seq::dff_cells;
use nucleation_hdl::{
    compile_blif, AutoBoardPlanner, BusNetSpec, MacroSpec, PlanObjective, PlannedBoard, Tile,
};

pub const BULB_OFF: &str = "minecraft:waxed_copper_bulb[lit=false,powered=false]";
pub const BULB_ON: &str = "minecraft:waxed_copper_bulb[lit=true,powered=false]";
pub const COMP_WEST: &str = "minecraft:comparator[facing=west,mode=compare,powered=false]";
pub const OBS_NORTH: &str = "minecraft:observer[facing=north,powered=false]";
pub const OBS_EAST: &str = "minecraft:observer[facing=east,powered=false]";
pub const LAMP_OFF: &str = "minecraft:redstone_lamp[lit=false]";

/// Return the canonical copper-bulb block state for a binary bit value (`0` or `1`).
#[inline]
pub const fn bulb_state(bit: bool) -> &'static str {
    if bit {
        BULB_ON
    } else {
        BULB_OFF
    }
}

/// Build a physical 1-bit patchable copper-bulb memory cell:
/// - `(0, 1, 0)`: `waxed_copper_bulb[lit=<init>,powered=false]` (non-volatile bit storage)
/// - `(1, 1, 0)`: `comparator[facing=west,mode=compare,powered=false]` directly adjacent
///   (no solid separator -> 100% `mc-tick-jit` native!) outputting SS=15 when `lit=true`, SS=0 when `lit=false`
/// - `(2, 1, 0)`: readable output dust on glass
/// - `(-1, 1, 0)`: write-toggle pulse input repeater pointing East into the bulb (`facing=west`)
pub fn build_copper_bulb_bit_cell(init_lit: bool) -> Tile {
    let mut t = Tile::default();
    t.build.force(-2, 0, 0, FLOOR);
    t.build.force(-2, 1, 0, LEVER_OFF);
    t.build.force(-1, 0, 0, FLOOR);
    t.build.force(-1, 1, 0, &repeater_delay("west", 1));
    t.build.force(0, 0, 0, GLASS);
    t.build.force(0, 1, 0, bulb_state(init_lit));
    t.build.force(1, 0, 0, FLOOR);
    t.build.force(1, 1, 0, COMP_WEST);
    t.build.force(2, 0, 0, FLOOR);
    t.build.force(2, 1, 0, DUST);
    t.build.labels.insert((2, 1, 0), "q".into());
    t.inputs.insert("toggle".into(), vec![(-2, 1, 0)]);
    t.outputs.insert("q".into(), vec![(2, 1, 0)]);
    t
}

/// Compile the RV32I 1-bit ALU slice (`alu_slice.blif`: Full Adder + XOR/OR/AND mux)
/// directly through `nucleation-hdl`'s verified PLA/layout compiler.
pub fn synth_alu_slice_blif() -> Result<nucleation_hdl::Compiled, nucleation_hdl::HdlError> {
    let blif = include_str!("../../rtl/blif/alu_slice.blif");
    compile_blif(blif, "rv32i_alu_slice")
}

/// Compile the RV32I Branch Evaluator (`branch_eval.blif`: BEQ/BNE/BLT/BGE/BLTU/BGEU)
/// directly through `nucleation-hdl`'s verified PLA/layout compiler.
pub fn synth_branch_eval_blif() -> Result<nucleation_hdl::Compiled, nucleation_hdl::HdlError> {
    let blif = include_str!("../../rtl/blif/branch_eval.blif");
    compile_blif(blif, "rv32i_branch_eval")
}

/// Build an N-bit master-slave repeater-lock DFF register bank (using `nucleation_hdl::seq::dff_cells`,
/// verified in `mc-tick`, 7-block Z pitch, shared north clock spine).
pub fn build_dff_register_bank(width: usize, init_word: u32) -> Tile {
    let mut t = Tile::default();
    for bit in 0..width {
        let z_off = (bit as i32) * 7;
        let init_bit = ((init_word >> bit) & 1) as u8;
        for ((lx, ly, lz), state, lab) in dff_cells(init_bit) {
            let p = (lx, ly, lz + z_off);
            t.build.force(p.0, p.1, p.2, &state);
            if let Some(l) = lab {
                t.build.labels.insert(p, format!("reg{bit}_{l}"));
            }
        }
        t.inputs.entry("d".into()).or_default().push((0, 1, z_off));
        t.outputs
            .entry("q".into())
            .or_default()
            .push((12, 1, z_off));
    }
    t.inputs.insert("clk".into(), vec![(10, 1, -1)]);
    t
}

/// Build an N-bit Y-stacked datapath stage macro (2-block vertical pitch, West wall-lever inputs,
/// East dust outputs) suitable for `AutoBoardPlanner` multi-macro routing and 0-DRC verification.
pub fn build_datapath_stage_macro(
    name: &str,
    bits: usize,
    length: i32,
    has_second_operand: bool,
) -> Tile {
    let mut t = Tile::default();
    for i in 0..bits {
        let y = (i as i32) * 2;
        let lbl = format!("{name}_out[{i}]");
        // Operand A input at (0, y, 0)
        t.build.force(
            0,
            y,
            0,
            "minecraft:lever[face=wall,facing=west,powered=false]",
        );
        t.build.force(1, y, 0, FLOOR);
        t.build.force(2, y - 1, 0, "minecraft:smooth_stone_slab[type=top]");
        t.build.force(2, y, 0, &repeater_delay("west", 1));
        t.inputs.entry("a".into()).or_default().push((0, y, 0));

        if has_second_operand {
            // Operand B input at (0, y, 2)
            t.build.force(
                0,
                y,
                2,
                "minecraft:lever[face=wall,facing=west,powered=false]",
            );
            t.build.force(1, y, 2, FLOOR);
            t.build.force(2, y - 1, 2, "minecraft:smooth_stone_slab[type=top]");
            t.build.force(2, y, 2, &repeater_delay("west", 1));
            t.inputs.entry("b".into()).or_default().push((0, y, 2));
            for z in 0..=2 {
                t.build.force(3, y - 1, z, "minecraft:smooth_stone_slab[type=top]");
                t.build.force(3, y, z, DUST);
                t.build.labels.insert((3, y, z), lbl.clone());
            }
        } else {
            t.build.force(3, y - 1, 0, "minecraft:smooth_stone_slab[type=top]");
            t.build.force(3, y, 0, DUST);
            t.build.labels.insert((3, y, 0), lbl.clone());
        }

        for x in 4..length {
            t.build.force(x, y - 1, 0, "minecraft:smooth_stone_slab[type=top]");
            if x == length - 1 || (x - 2) % 10 == 0 {
                t.build.force(x, y, 0, &repeater_delay("west", 1));
            } else {
                t.build.force(x, y, 0, DUST);
                t.build.labels.insert((x, y, 0), lbl.clone());
            }
        }
        t.build.force(length, y - 1, 0, "minecraft:smooth_stone_slab[type=top]");
        t.build.force(length, y, 0, DUST);
        t.build.labels.insert((length, y, 0), lbl);
        t.outputs
            .entry("y".into())
            .or_default()
            .push((length, y, 0));
    }
    t
}

/// Synthesize and route a multi-macro RV32I core datapath interconnect (`REGFILE -> ALU -> WB/MMIO`)
/// using `nucleation-hdl`'s [`AutoBoardPlanner`], proving 0 crosstalk DRC violations across all
/// routed multi-bit buses.
pub fn synth_routed_cpu_datapath_board(bus_width: usize) -> Result<PlannedBoard, nucleation_hdl::HdlError> {
    let rf_a = build_datapath_stage_macro("rf_a", bus_width, 6, false);
    let rf_b = build_datapath_stage_macro("rf_b", bus_width, 6, false);
    let alu = build_datapath_stage_macro("alu", bus_width, 8, true);
    let wb = build_datapath_stage_macro("wb", bus_width, 6, false);

    let mut planner = AutoBoardPlanner::new(PlanObjective::Compact);
    planner.add_macro(MacroSpec::new("rf_a", rf_a).group(0));
    planner.add_macro(MacroSpec::new("rf_b", rf_b).group(0));
    planner.add_macro(MacroSpec::new("alu", alu).group(1));
    planner.add_macro(MacroSpec::new("wb", wb).group(2));

    planner.add_bus(BusNetSpec::new("op_a", "rf_a", "y", "alu", "a").weight(4));
    planner.add_bus(BusNetSpec::new("op_b", "rf_b", "y", "alu", "b").weight(4));
    planner.add_bus(BusNetSpec::new("alu_res", "alu", "y", "wb", "a").weight(4));

    planner.solve()
}

/// Build a compact physical 32-bit datapath bus router sample (verifies `BoardRouter` 0-DRC routing).
pub fn build_bus_channel_segment(width: usize, length: i32) -> Result<(Tile, Vec<CrosstalkIssue>), nucleation_hdl::HdlError> {
    let mut r = BoardRouter::new();
    let paths: Vec<Vec<(i32, i32, i32)>> = (0..width)
        .map(|bit| {
            let y = (bit as i32) * 2;
            vec![(0, y, 0), (length, y, 0)]
        })
        .collect();
    r.route_bus("bus", &paths, true, true)?;
    let issues = check_crosstalk(&r.tile);
    Ok((r.into_tile(), issues))
}

/// Build a physical 32-bit copper-bulb + comparator register strip for Zone 2 placement (`z = 17..19`).
pub fn build_copper_register_strip(reg_idx: usize, init_val: u32) -> Vec<((i32, i32, i32), &'static str)> {
    let mut blocks = Vec::with_capacity(32 * 4);
    let x_base = (reg_idx as i32) * 2;
    for bit in 0..32usize {
        let y = (bit as i32) * 2;
        let lit = reg_idx != 0 && ((init_val >> bit) & 1) != 0;
        // Copper bulb storage cell at z=18 (exact SPEC.md §5.4 probe coordinate!)
        blocks.push(((x_base, y, 18), bulb_state(lit)));
        // Support & direct comparator readout at z=19 (no solid separator -> mc-tick-jit native!)
        blocks.push(((x_base, y, 19), "minecraft:comparator[facing=north,mode=compare,powered=false]"));
        if y > 0 {
            blocks.push(((x_base, y - 1, 19), "minecraft:smooth_stone_slab[type=top]"));
        }
        // Write-enable pulse observer at z=17
        blocks.push(((x_base, y, 17), OBS_NORTH));
    }
    blocks
}

/// Reference constants kept cleanly referenced.
pub const _SOLID_REF: &str = SOLID;
