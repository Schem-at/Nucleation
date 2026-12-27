//! What the assembly refuses: parts in each other's place, shorts between parts, open pins.

use riscv_cpu::assembly::Assembly;
use riscv_cpu::contract::{BuiltTile, EAST, STONE};

/// Four blocks of wire along x with a repeater at each end.
fn wire(asm: &mut Assembly, name: &str, (x, z): (i32, i32)) {
    asm.claim(name.into(), |t| {
        t.repeater((x, 1, z), EAST, 1, STONE);
        (1..5).for_each(|n| t.dust((x + n, 1, z), STONE));
        t.repeater((x + 5, 1, z), EAST, 1, STONE);
    });
}

fn finish(second_wire_at: (i32, i32)) -> Result<BuiltTile, String> {
    let mut asm = Assembly::new("wires");
    wire(&mut asm, "one", (0, 0));
    wire(&mut asm, "two", second_wire_at);
    asm.finish(4).map(|(tile, _)| tile)
}

#[test]
fn two_wires_apart_are_fine() {
    assert_eq!(finish((0, 2)).unwrap().blocks.len(), 24);
}

#[test]
fn touching_wires_are_a_short() {
    let error = finish((0, 1)).unwrap_err();
    assert!(
        error.contains("shorts") && error.contains("hears"),
        "{error}"
    );
}

#[test]
fn parts_cannot_share_cells() {
    let error = finish((2, 0)).unwrap_err();
    assert!(error.contains("two overlaps one"), "{error}");
}

#[test]
fn every_input_needs_a_driver() {
    let mut tile = BuiltTile::new("buffer");
    tile.repeater((0, 1, 0), EAST, 1, STONE);
    tile.inputs.insert("in".into(), vec![(0, 1, 0)]);
    let tile = tile.finish(2);
    let place = |driven: bool| {
        let mut asm = Assembly::new("chain");
        if driven {
            asm.claim("driver".into(), |t| t.repeater((-1, 1, 0), EAST, 1, STONE));
            asm.contact((-1, 1, 0));
        }
        asm.place(&tile, (0, 0, 0), "buffer");
        asm.tile.inputs.clear();
        asm.finish(4)
    };
    assert!(place(true).is_ok());
    assert_eq!(place(false).unwrap_err(), "nothing drives buffer.in[0]");
}
