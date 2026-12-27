//! The real component tiles, converted from the types of their crates.
//!
//! Levers on input pins are test drivers; they are taken off here. Nothing else is changed.

use crate::assembly::without_levers;
use crate::contract::{drc, BuiltTile, Violation, P3};

macro_rules! convert {
    ($tile:expr) => {{
        let t = $tile;
        BuiltTile {
            name: t.name,
            blocks: t.blocks,
            inputs: t.inputs,
            outputs: t.outputs,
            latency_gt: t.latency_gt,
            dims: t.dims,
            ..BuiltTile::default()
        }
    }};
}

macro_rules! import {
    ($tile:expr) => {
        without_levers(convert!($tile))
    };
}

pub fn alu() -> BuiltTile {
    import!(astra_alu::build_alu_32())
}

pub fn regfile() -> BuiltTile {
    import!(astra_regfile::build_regfile_32x32())
}

/// The +4 adder has a lane for "no carry into bit 2", which nothing drives because there always is
/// one. The design-rule check would call it dead, so `always_zero` lists what the check reports
/// for the untouched tile with its levers in place.
pub fn pc_unit() -> BuiltTile {
    let tile = convert!(astra_regfile::build_pc_unit_32());
    let dead = |v| match v {
        Violation::DeadDust { pos } => Some(pos),
        _ => None,
    };
    let zero: Vec<P3> = drc(&tile).violations.into_iter().filter_map(dead).collect();
    let mut tile = without_levers(tile);
    tile.always_zero = zero;
    tile
}

/// The PC unit as a counter: bits 2 and up of `pc` count the pulses on `clk`. The levers of the
/// jump inputs stay in place, turned off.
pub fn counter() -> BuiltTile {
    let mut tile = pc_unit();
    let levers = astra_regfile::build_pc_unit_32();
    for port in ["next_pc", "pc_src"] {
        for pin in tile.inputs.remove(port).into_iter().flatten() {
            tile.set(pin, &levers.blocks[&pin]);
        }
    }
    let enable = tile
        .inputs
        .remove("pc_we")
        .expect("the PC unit has an enable")[0];
    tile.set(enable, "minecraft:redstone_block");
    tile
}

pub fn decoder() -> BuiltTile {
    import!(astra_decoder::build_rv32i_decoder())
}

pub fn imm_gen() -> BuiltTile {
    import!(astra_decoder::build_imm_gen())
}

pub fn imem(words: usize) -> BuiltTile {
    import!(astra_memory::build_imem(words))
}

pub fn dmem(words: usize) -> BuiltTile {
    import!(astra_memory::build_dmem(words))
}

/// The GPU decodes three address bits. The levers of the others stay in place, turned off.
pub fn gpu() -> BuiltTile {
    let mut tile = convert!(astra_gpu::build_gpu_mmio_128x128());
    tile.inputs.get_mut("addr").expect("an address").truncate(3);
    without_levers(tile)
}
