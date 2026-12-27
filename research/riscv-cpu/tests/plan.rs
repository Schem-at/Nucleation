//! The components keep their contract and the machine as it is routed keeps its clock.

use riscv_cpu::clock::ClockConfig;
use riscv_cpu::contract::EAST;
use riscv_cpu::cpu::{build_cpu, CpuConfig};
use riscv_cpu::plan::{accept, component};
use riscv_cpu::{parts, BuiltTile};

#[test]
fn the_real_components_are_accepted() {
    let tiles = [
        ("imem", parts::imem(2048)),
        ("dmem", parts::dmem(2048)),
        ("decoder", parts::decoder()),
        ("imm_gen", parts::imm_gen()),
        ("regfile", parts::regfile()),
        ("pc_unit", parts::pc_unit()),
        ("alu", parts::alu()),
        ("gpu", parts::gpu()),
    ];
    for (name, mut tile) in tiles {
        // `parts` takes the test levers off the pins.
        let pins: Vec<_> = tile.inputs.values().flatten().copied().collect();
        for p in pins
            .into_iter()
            .filter(|&p| tile.is_free(p))
            .collect::<Vec<_>>()
        {
            tile.set(p, "minecraft:lever[face=floor,facing=east,powered=false]");
        }
        assert_eq!(
            accept(component(name), &tile),
            Vec::<String>::new(),
            "{name}"
        );
    }
}

#[test]
fn an_instruction_fits_the_clock() {
    let cpu = build_cpu(CpuConfig::default()).unwrap();
    // The least that must be left; the delays themselves are exact.
    let spare = 4;
    for b in cpu.budgets() {
        println!(
            "{:5} of {:5}, margin {:4}  {}",
            b.needed(),
            b.has,
            b.margin(),
            b.path
        );
        assert!(b.margin() >= spare, "{}", b.path);
    }
    // The build refuses a clock that is too fast for its wires.
    let clock = ClockConfig {
        exec: cpu.config.clock.exec - 20,
        ..cpu.config.clock
    };
    let refused = build_cpu(CpuConfig {
        clock,
        ..cpu.config
    });
    assert!(refused
        .err()
        .is_some_and(|e| e.contains("comparison at the branch latch")));
}

#[test]
fn acceptance_names_every_mismatch() {
    let imm = component("imm_gen");
    let mut t = BuiltTile::new("imm");
    for (x, port) in [(0, "instr"), (4, "imm")] {
        let pins: Vec<_> = (0..32).map(|b| (x, 1, 2 * b)).collect();
        pins.iter()
            .for_each(|&p| t.repeater(p, EAST, 1, "minecraft:stone"));
        if x == 0 {
            &mut t.inputs
        } else {
            &mut t.outputs
        }
        .insert(port.into(), pins);
    }
    let mut good = t.clone().finish(imm.max_latency_gt);
    good.dims = imm.envelope;
    assert_eq!(accept(imm, &good), Vec::<String>::new());

    let mut bad = t.finish(imm.max_latency_gt + 2);
    bad.dims.1 = imm.envelope.1 + 1;
    let pin = bad.inputs["instr"][0];
    bad.inputs.insert("enable".into(), vec![pin]);
    bad.outputs.get_mut("imm").unwrap().pop();
    let problems = accept(imm, &bad).join("; ");
    for part in ["imm: 31 pins", "enable", "30 gt", "does not fit"] {
        assert!(problems.contains(part), "{part} missing in {problems}");
    }
}
