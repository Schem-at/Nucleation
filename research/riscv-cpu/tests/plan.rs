//! The floorplan and the timing budget add up.

use riscv_cpu::clock::{ClockConfig, RELAUNCH_GT};
use riscv_cpu::contract::EAST;
use riscv_cpu::plan::{accept, budgets, component, COMPONENTS};
use riscv_cpu::BuiltTile;

#[test]
fn components_do_not_overlap() {
    const AISLE: i32 = 8;
    for (i, a) in COMPONENTS.iter().enumerate() {
        for b in &COMPONENTS[i + 1..] {
            let apart =
                |ao: i32, ae: i32, bo: i32, be: i32| ao + ae + AISLE <= bo || bo + be + AISLE <= ao;
            assert!(
                apart(a.origin.0, a.envelope.0, b.origin.0, b.envelope.0)
                    || apart(a.origin.1, a.envelope.1, b.origin.1, b.envelope.1)
                    || apart(a.origin.2, a.envelope.2, b.origin.2, b.envelope.2),
                "{} and {}",
                a.name,
                b.name
            );
        }
    }
}

#[test]
fn an_instruction_fits_the_clock() {
    let clock = ClockConfig::MACHINE;
    clock.validate().unwrap();
    println!("{clock:?} period {}", clock.slots() + RELAUNCH_GT);
    let budgets = budgets(&clock);
    for b in &budgets {
        println!(
            "{:5} of {:5}, margin {:4}  {}",
            b.needed(),
            b.has,
            b.margin(),
            b.path
        );
    }
    let tight: Vec<_> = budgets
        .iter()
        .filter(|b| b.margin() < 40)
        .map(|b| b.path)
        .collect();
    assert!(tight.is_empty(), "less than 40 gt left: {tight:?}");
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
    let good = t.clone().finish(44);
    assert_eq!(accept(imm, &good), Vec::<String>::new());

    let mut bad = t.finish(46);
    bad.dims.1 = 9;
    let pin = bad.inputs["instr"][0];
    bad.inputs.insert("enable".into(), vec![pin]);
    bad.outputs.get_mut("imm").unwrap().pop();
    let problems = accept(imm, &bad).join("; ");
    for part in ["imm: 31 pins", "enable", "46 gt", "does not fit"] {
        assert!(problems.contains(part), "{part} missing in {problems}");
    }
}
