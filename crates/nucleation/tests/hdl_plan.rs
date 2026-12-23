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

#[cfg(feature = "mc-tick")]
#[test]
fn baked_analog_signal_survives_both_formats_without_an_update_tick() {
    use nucleation::formats::litematic;
    use nucleation::tick::{self, Pos, TickSettleMode};

    // The XOR cell produces a partial-strength difference. The powered
    // flag cannot tell a loader what that difference was.
    let pins = hdl::PortLayout::from([
        ("a".into(), (0, 0)),
        ("b".into(), (0, 1)),
        ("f".into(), (1, 0)),
    ]);
    let text = ".inputs a b\n.outputs f\n.names a b f\n10 1\n01 1\n";
    let mut design = hdl::compile_blif_with_layout(text, "xor", &pins).unwrap();
    let mut sim = hdl::verify::simulate(&design.build, 500).unwrap();
    let (x, y, z) = design.levers[0].1;
    sim.use_block(x, y, z);
    assert!(sim.settle(500));
    hdl::verify::bake(&mut design.build, &sim);
    let (x0, y0, z0) = design.build.bounds().0;
    let expected = sim
        .sim
        .comparator_outputs()
        .iter()
        .filter(|(_, out)| **out != 0)
        .map(|(p, &out)| (*p, out))
        .collect::<Vec<_>>();
    assert!(expected.iter().any(|&(_, level)| (1..15).contains(&level)));
    for &(pos, level) in &expected {
        assert_eq!(
            design.build.comparator_outputs[&(pos.x + x0, pos.y + y0, pos.z + z0)],
            level
        );
    }
    let mut s = UniversalSchematic::from_hdl(&design).unwrap();
    s.metadata.mc_version = Some(4189);
    for copy in [
        schematic::from_schematic(&schematic::to_schematic(&s).unwrap()).unwrap(),
        litematic::from_litematic(&litematic::to_litematic(&s).unwrap()).unwrap(),
    ] {
        let loaded =
            tick::from_schematic(&copy, TickSettleMode::InWorld, Pos::new(0, 64, 0), &[]).unwrap();
        for &(pos, level) in &expected {
            assert_eq!(loaded.comparator_outputs().get(&pos), Some(&level));
        }
    }
    sim.use_block(x, y, z);
    assert!(sim.settle(500));
    hdl::verify::bake(&mut design.build, &sim);
    assert!(design.build.comparator_outputs.is_empty());
}
