// Run the backplane's own DRC without a circular dependency on riscv-cpu.
#[allow(dead_code)]
#[path = "../../../src/contract.rs"]
mod contract;
#[allow(dead_code)]
#[path = "../../../src/hash.rs"]
mod hash;

use astra_decoder::{build_imm_gen, build_rv32i_decoder, BuiltTile, Point};
use nucleation::{formats::schematic, UniversalSchematic};

fn check_blocks(tile: &BuiltTile, bytes: &[u8]) {
    let saved = schematic::from_schematic(bytes).unwrap();
    assert_eq!(saved.get_tight_dimensions(), tile.dims);
    assert_eq!(saved.total_blocks() as usize, tile.blocks.len());
    let at = |p: Point| tile.blocks.get(&p).map(String::as_str).unwrap_or("");
    for (&(x, y, z), state) in &tile.blocks {
        let block = UniversalSchematic::parse_block_string(state).unwrap().0;
        assert_eq!(
            saved.get_block(x, y, z),
            Some(&block),
            "export at {x},{y},{z}"
        );
        let support = match block.get_name() {
            "minecraft:redstone_wire" => {
                // Every dust plane is flat. Reject spurs and runs longer
                // than the 15 cells a single source can drive.
                let (dx, dz) = match y % 4 {
                    3 => (1, 0),
                    1 => (0, 1),
                    _ => panic!("dust on y={y}"),
                };
                let wire = |x, z| at((x, y, z)).starts_with("minecraft:redstone_wire");
                assert!(!wire(x + dz, z + dx) && !wire(x - dz, z - dx));
                if !wire(x - dx, z - dz) {
                    let length = (0..).take_while(|n| wire(x + n * dx, z + n * dz)).count();
                    assert!(length <= 15, "{length} dust at {x},{y},{z}");
                }
                (x, y - 1, z)
            }
            "minecraft:repeater" => {
                assert!(state.contains("locked=false"));
                (x, y - 1, z)
            }
            "minecraft:redstone_wall_torch" if state.contains("facing=south") => (x, y, z - 1),
            "minecraft:redstone_wall_torch" if state.contains("facing=east") => (x - 1, y, z),
            "minecraft:redstone_wall_torch" if state.contains("facing=north") => (x, y, z + 1),
            "minecraft:redstone_wall_torch" if state.contains("facing=west") => (x + 1, y, z),
            name if name.ends_with("_concrete") => continue,
            other => panic!("unexpected {other}"),
        };
        assert!(
            at(support).ends_with("_concrete"),
            "missing support {support:?} for {state}"
        );
    }
    let ((x, y, z), limit, gt) = match tile.name.as_str() {
        "rv32i_decoder" => ((68, 24, 52), 14_000, 30),
        "imm_gen" => ((66, 24, 44), 10_000, 28),
        _ => unreachable!(),
    };
    assert!(tile.dims.0 <= x && tile.dims.1 <= y && tile.dims.2 <= z);
    assert!(tile.blocks.len() < limit);
    assert!(tile.latency_gt <= gt);
    assert_eq!(tile.inputs["instr"].len(), 32);
    for (b, &p) in tile.inputs["instr"].iter().enumerate() {
        assert_eq!(p, (2 * b as i32, tile.dims.1 - 1, 0));
        assert!(at(p).contains("repeater[") && at(p).contains("facing=north"));
    }
    for pins in tile.outputs.values() {
        for (b, &p) in pins.iter().enumerate() {
            assert_eq!(p, (pins[0].0 + 2 * b as i32, pins[0].1, tile.dims.2 - 1));
            assert!(at(p).contains("repeater[") && at(p).contains("facing=north"));
        }
    }
    let imported = contract::BuiltTile {
        name: tile.name.clone(),
        blocks: tile.blocks.clone(),
        inputs: tile.inputs.clone(),
        outputs: tile.outputs.clone(),
        latency_gt: tile.latency_gt,
        dims: tile.dims,
        ..Default::default()
    };
    let report = contract::drc(&imported);
    report.assert_clean();
    eprintln!(
        "{}: {} blocks, {} dust, {} gates, {} nets",
        tile.name, report.blocks, report.dust, report.gates, report.nets
    );
}

#[test]
fn schematic_round_trip_and_supports() {
    check_blocks(
        &build_rv32i_decoder(),
        include_bytes!("../rv32i_decoder.schem"),
    );
    check_blocks(&build_imm_gen(), include_bytes!("../imm_gen.schem"));
}
