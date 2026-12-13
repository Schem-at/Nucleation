//! The HDL compiler can feed the normal schematic and simulation workflows.
#![cfg(feature = "hdl")]

use nucleation::{formats::schematic, hdl, UniversalSchematic};

#[test]
fn export_preserves_clock_state_and_typed_ports() {
    let pins = hdl::PortLayout::from([("clk".into(), (1, 0)), ("q".into(), (0, 0))]);
    let text = ".inputs clk\n.outputs q\n.names q d\n0 1\n.latch d q re clk 1\n";
    let design = hdl::compile_blif_with_layout(text, "toggle", &pins).unwrap();
    let s = UniversalSchematic::from_hdl(&design).unwrap();
    assert_eq!(s.get_bounding_box().min, design.stats.bounds.0);
    assert_eq!(s.get_bounding_box().max, design.stats.bounds.1);
    let clock = design.clock.as_ref().unwrap().lever;
    assert_eq!(
        s.get_block(clock.0, clock.1, clock.2).unwrap().name,
        "minecraft:lever"
    );
    let bytes = schematic::to_schematic(&s).unwrap();
    let reloaded = schematic::from_schematic(&bytes).unwrap();
    let contract = reloaded.embedded_cell_contract().unwrap().unwrap();
    assert!(contract.io.get_input("clk").is_some());
    assert!(contract.io.get_output("q").is_some());
    assert_eq!(
        reloaded.metadata.cell_contract.as_ref().unwrap(),
        &design.cell_contract_json()
    );
}
