//! The real component tiles, converted from the types of their crates.
//!
//! Levers on input pins are test drivers; they are taken off here. Nothing else is changed.

use crate::assembly::without_levers;
use crate::contract::{add, diode_flow, drc, BuiltTile, Violation, DOWN, P3, WEST};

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

/// Take the levers off a tile in which some dust has no driver by design. The design-rule check
/// would call it dead, so `always_zero` lists what the check reports while the levers are in place.
fn with_dead_dust(tile: BuiltTile) -> BuiltTile {
    let dead = |v| match v {
        Violation::DeadDust { pos } => Some(pos),
        _ => None,
    };
    let zero: Vec<P3> = drc(&tile).violations.into_iter().filter_map(dead).collect();
    let mut tile = without_levers(tile);
    tile.always_zero = zero;
    tile
}

/// The +4 adder has a lane for "no carry into bit 2", which nothing drives because there always is
/// one.
pub fn pc_unit() -> BuiltTile {
    with_dead_dust(convert!(astra_regfile::build_pc_unit_32()))
}

pub fn decoder() -> BuiltTile {
    import!(astra_decoder::build_rv32i_decoder())
}

pub fn imm_gen() -> BuiltTile {
    import!(astra_decoder::build_imm_gen())
}

/// The instruction memory with every bit set. Without its ones a read line has no driver at all,
/// so this is the image to check; the machine is flashed afterwards.
pub fn imem(words: usize) -> BuiltTile {
    let mut tile = astra_memory::build_imem(words);
    astra_memory::flash_imem(&mut tile.blocks, &vec![u32::MAX; words]);
    import!(tile)
}

/// The blocks that make up a one in the instruction memory, for each bit of each word: the tap at
/// its place, and the glass below a tap that needs some. A zero leaves the cells empty.
pub fn imem_ones(tile: &BuiltTile, words: usize) -> Vec<Vec<(P3, String)>> {
    let cells = (0..words).flat_map(|w| (0..32).map(move |b| (w, b)));
    cells
        .map(|(w, b)| {
            let tap = astra_memory::flash_point(false, w, b);
            let floor = add(tap, DOWN);
            [tap, floor]
                .into_iter()
                .filter_map(|p| Some((p, tile.blocks.get(&p)?.clone())))
                .collect()
        })
        .collect()
}

pub fn dmem(words: usize) -> BuiltTile {
    import!(astra_memory::build_dmem(words))
}

/// Some lanes of its register and result words are constant.
pub fn gpu() -> BuiltTile {
    with_dead_dust(gpu_with_levers())
}

/// The GPU, ready to be driven by hand.
///
/// Its `busy` is the meeting of two wires, one from the line drawer and one from the multiplier.
/// They leave on the west side and meet on a strip that runs along the whole tile, past the result
/// pins, which leaves no way out for bits 0 and 1 of `rdata`. That strip is taken off, and the wires
/// are the outputs `drawing` and `multiplying`.
pub fn gpu_with_levers() -> BuiltTile {
    let mut tile = convert!(astra_gpu::build_gpu_mmio_128x128());
    let pins = [
        ("drawing", (-78, 168, -24)),
        ("multiplying", (-78, 168, -240)),
    ];
    let strip = |p: &P3| p.0 < -78 && (167..=169).contains(&p.1);
    tile.blocks.retain(|p, _| !strip(p));
    tile.outputs.remove("busy");
    for (name, pin) in pins {
        let flow = tile.blocks.get(&pin).and_then(|b| diode_flow(b));
        assert_eq!(flow, Some(WEST), "the GPU has changed at {pin:?}");
        tile.outputs.insert(name.into(), vec![pin]);
    }
    let latency = tile.latency_gt;
    tile.finish(latency)
}
