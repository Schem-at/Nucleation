//! The register file and the PC as the machine uses them, with the risers and pins `kit` adds.

use std::sync::LazyLock;

use riscv_cpu::cpu::CpuConfig;
use riscv_cpu::kit::{kit, Kit};
use riscv_cpu::machine::TileRun;
use riscv_cpu::{drc, BuiltTile};

static KIT: LazyLock<Kit> = LazyLock::new(|| kit(&CpuConfig::of(64, 64, false)).unwrap());

/// A part with levers on all pins that a wire of the machine would end in.
fn with_levers(part: &str) -> BuiltTile {
    let mut tile = KIT.parts[KIT.part(part)].tile.clone();
    let pins: Vec<_> = tile.inputs.values().flatten().copied().collect();
    for p in pins {
        if tile.is_free(p) {
            tile.set(p, "minecraft:lever[face=floor,facing=east,powered=false]");
        }
    }
    // Dust turns to a lever beside it.
    let latency = tile.latency_gt;
    tile.finish(latency)
}

fn bench(part: &str) -> TileRun {
    TileRun::load(&with_levers(part)).unwrap()
}

/// One pulse of the length the sequencer gives.
fn clock(run: &mut TileRun) {
    run.tick(60);
    run.set("clk", 1).unwrap();
    run.tick(8);
    run.set("clk", 0).unwrap();
    run.tick(60);
}

#[test]
fn both_pass_the_design_rules() {
    for part in ["regfile", "pc"] {
        drc(&with_levers(part)).assert_clean();
    }
}

#[test]
fn every_pair_of_registers_reads_right() {
    let tile = &KIT.parts[KIT.part("regfile")].tile;
    let wait = u64::from(tile.latency_gt + KIT.delays["regfile risers"]);
    let mut run = bench("regfile");
    let value = |r: u32| match r {
        0 => 0,
        r => r.wrapping_mul(0x9E37_79B9) ^ 0x1234_5678,
    };
    run.set("rd_we", 1).unwrap();
    for r in 0..32 {
        run.set("rd_addr", r).unwrap();
        // x0 is written too, and has to stay zero.
        run.set("rd_data", value(r) | u32::from(r == 0)).unwrap();
        clock(&mut run);
    }
    // `rd_we` leaks a little way into two of the read stairs (`BuiltTile::faint`), so both of its
    // values are tried.
    for enable in [1, 0] {
        run.set("rd_we", enable).unwrap();
        run.tick(100);
        for (a, b) in (0..32).flat_map(|a| (0..32).map(move |b| (a, b))) {
            run.set("rs1_addr", a).unwrap();
            run.set("rs2_addr", b).unwrap();
            run.tick(wait);
            let seen = (run.read("rs1_data"), run.read("rs2_data"));
            assert_eq!(seen, (value(a), value(b)), "x{a}, x{b}, rd_we {enable}");
        }
    }
}

#[test]
fn the_pc_steps_jumps_and_resets() {
    let mut run = bench("pc");
    run.set("reset", 1).unwrap();
    clock(&mut run);
    run.set("reset", 0).unwrap();
    assert_eq!(run.read("pc"), 0);
    for i in 1..5 {
        clock(&mut run);
        assert_eq!((run.read("pc"), run.read("pc_plus4")), (4 * i, 4 * i + 4));
    }
    run.set("next_pc", 0xDEAD_BEE0).unwrap();
    run.set("pc_src", 1).unwrap();
    clock(&mut run);
    assert_eq!(
        (run.read("pc"), run.read("pc_plus4")),
        (0xDEAD_BEE0, 0xDEAD_BEE4)
    );
    run.set("pc_src", 0).unwrap();
    clock(&mut run);
    assert_eq!(run.read("pc"), 0xDEAD_BEE4);
    run.set("reset", 1).unwrap();
    clock(&mut run);
    assert_eq!(run.read("pc"), 0);
}
