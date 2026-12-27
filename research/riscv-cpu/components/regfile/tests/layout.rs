//! Check both the generated map and the shipped Sponge files.
use astra_regfile::*;
use nucleation::{BlockState, UniversalSchematic};

fn check(t: BuiltTile, dims: Point, count: usize, latency: u32, bytes: &[u8]) {
    assert_eq!(t.dims, dims);
    assert_eq!(t.latency_gt, latency);
    assert_eq!(t.blocks.len(), count);
    let saved = UniversalSchematic::from_schematic(bytes).unwrap();
    assert_eq!(saved.get_dimensions(), dims);
    assert_eq!(
        saved
            .iter_blocks()
            .filter(|(_, s)| s.get_name() != "minecraft:air")
            .count(),
        count
    );
    let solid = |p| {
        matches!(
            t.blocks[&p].split('[').next(),
            Some("minecraft:blue_concrete" | "minecraft:target")
        )
    };
    for (&(x, y, z), state) in &t.blocks {
        let mut want = BlockState::from_block_string(state).unwrap();
        let mut got = saved.get_block(x, y, z).unwrap().clone();
        want.properties.sort();
        got.properties.sort();
        assert_eq!(got, want, "different saved block at {x} {y} {z}");
        match want.get_name() {
            "minecraft:glass" | "minecraft:blue_concrete" | "minecraft:target" => {}
            "minecraft:redstone_torch" => assert!(solid((x, y - 1, z))),
            "minecraft:redstone_wall_torch" => {
                let (dx, dz) = match want.get_property("facing").unwrap().as_str() {
                    "east" => (-1, 0),
                    "west" => (1, 0),
                    "north" => (0, 1),
                    "south" => (0, -1),
                    other => panic!("unexpected torch {other}"),
                };
                assert!(solid((x + dx, y, z + dz)));
            }
            "minecraft:redstone_wire"
            | "minecraft:lever"
            | "minecraft:repeater"
            | "minecraft:comparator" => {
                assert!(t.blocks[&(x, y - 1, z)] == "minecraft:glass" || solid((x, y - 1, z)));
            }
            other => panic!("unexpected block {other}"),
        }
    }
    for pins in t.inputs.values().chain(t.outputs.values()) {
        let (x, y, z) = pins[0];
        for (bit, &p) in pins.iter().enumerate() {
            assert_eq!(p, (x, y + 2 * bit as i32, z));
        }
    }
}

#[test]
fn physical_layout_and_exports() {
    check(
        build_regfile_32x32(),
        (55, 78, 36),
        74_914,
        34,
        include_bytes!("../regfile32x32.schem"),
    );
    check(
        build_pc_unit_32(),
        (17, 66, 18),
        5_094,
        34,
        include_bytes!("../pc_unit32.schem"),
    );
}
