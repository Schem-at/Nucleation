//! End-to-end tests for custom-hardware-first synthesis:
//! [`HardwareLibrary`], [`SynthPolicy`], [`BoardSynthesizer`], hierarchical
//! `.subckt` / [`Component::custom_instance`], and [`AutoBoardPlanner`] wiring.

use std::collections::BTreeMap;

use nucleation_hdl::{
    components::Component,
    pla::{DUST, LEVER_OFF},
    routing::{repeater_delay, FLOOR, GLASS},
    BoardSynthesizer, CellResolution, HardwareLibrary, HardwareRequest, HdlError, PlanObjective,
    SynthPolicy, Tile,
};

/// Tiny reusable custom N-bit inverter tile (West wall levers `a`, East dust `y`).
fn custom_inverter_tile(width: usize) -> Tile {
    let mut t = Tile::default();
    for i in 0..width {
        let y = (i as i32) * 2;
        let lbl = format!("y[{i}]");
        t.build
            .force(0, y, 0, "minecraft:lever[face=wall,facing=west,powered=false]");
        t.build.force(1, y, 0, FLOOR);
        t.build
            .force(2, y, 0, "minecraft:redstone_wall_torch[facing=east,lit=true]");
        t.build.force(3, y - 1, 0, GLASS);
        t.build.force(3, y, 0, DUST);
        t.build.labels.insert((3, y, 0), lbl);
        t.inputs.entry("a".into()).or_default().push((0, y, 0));
        t.outputs.entry("y".into()).or_default().push((3, y, 0));
    }
    t
}

/// Tiny reusable custom N-bit buffer tile (West wall levers `a`, East dust `y`).
fn custom_buffer_tile(width: usize) -> Tile {
    let mut t = Tile::default();
    for i in 0..width {
        let y = (i as i32) * 2;
        let lbl = format!("y[{i}]");
        t.build
            .force(0, y, 0, "minecraft:lever[face=wall,facing=west,powered=false]");
        t.build.force(1, y, 0, FLOOR);
        t.build.force(2, y - 1, 0, GLASS);
        t.build.force(2, y, 0, &repeater_delay("west", 1));
        t.build.force(3, y - 1, 0, GLASS);
        t.build.force(3, y, 0, DUST);
        t.build.labels.insert((3, y, 0), lbl);
        t.inputs.entry("a".into()).or_default().push((0, y, 0));
        t.outputs.entry("y".into()).or_default().push((3, y, 0));
    }
    t
}

/// Tiny reusable custom N-bit register tile (`clk[1]`, `d[N]` -> `q[N]`).
fn custom_register_tile(req: &HardwareRequest) -> Result<Tile, HdlError> {
    let mut t = Tile::default();
    for i in 0..req.width {
        let y = (i as i32) * 2;
        let lbl = format!("q[{i}]");
        t.build
            .force(0, y, 0, "minecraft:lever[face=wall,facing=west,powered=false]");
        t.build.force(1, y, 0, FLOOR);
        t.build.force(2, y - 1, 0, GLASS);
        t.build.force(2, y, 0, &repeater_delay("west", 1));
        t.build.force(3, y - 1, 0, GLASS);
        t.build.force(3, y, 0, DUST);
        t.build.labels.insert((3, y, 0), lbl);
        t.inputs.entry("d".into()).or_default().push((0, y, 0));
        t.outputs.entry("q".into()).or_default().push((3, y, 0));
    }
    if req.inputs.contains_key("clk") {
        t.build.force(0, -2, 0, LEVER_OFF);
        t.build.force(0, -3, 0, FLOOR);
        t.inputs.insert("clk".into(), vec![(0, -2, 0)]);
    }
    Ok(t)
}

const REG4_BLIF: &str = "\
.model reg4
.inputs clk d[0] d[1] d[2] d[3]
.outputs q[0] q[1] q[2] q[3]
.latch d[0] q[0] re clk 0
.latch d[1] q[1] re clk 0
.latch d[2] q[2] re clk 0
.latch d[3] q[3] re clk 0
.end
";

#[test]
fn default_register_synthesis_is_blocked_under_custom_first_policy() {
    let empty_lib = HardwareLibrary::new();
    let synth = BoardSynthesizer::new(&empty_lib, SynthPolicy::custom_first());

    let audit = synth.audit_blif(REG4_BLIF).unwrap();
    assert!(!audit.is_allowed());
    assert!(matches!(
        audit.resolutions.as_slice(),
        [CellResolution::Blocked { kind, .. }] if kind == "register"
    ));

    let err = synth
        .synthesize_blif(REG4_BLIF, "reg4", PlanObjective::Balanced)
        .unwrap_err();
    assert!(
        err.to_string().contains("default HDL register synthesis is disabled"),
        "unexpected error: {err}"
    );
}

#[test]
fn custom_register_provider_replaces_default_latch_synthesis() {
    let mut lib = HardwareLibrary::new();
    lib.register_registers(custom_register_tile);

    // Even under strict custom_only(), pure register BLIF succeeds with 0 default synthesis!
    let synth = BoardSynthesizer::new(&lib, SynthPolicy::custom_only());
    let audit = synth.audit_blif(REG4_BLIF).unwrap();
    assert!(audit.is_allowed());
    assert!(!audit.uses_default_synthesis());

    let board = synth
        .synthesize_blif(REG4_BLIF, "reg4", PlanObjective::Balanced)
        .unwrap();
    assert!(board.default_synthesized.is_empty());
    assert_eq!(board.custom_instances.len(), 1);
    assert_eq!(board.custom_instances[0].kind, "register");
    assert_eq!(board.custom_instances[0].width, 4);
    assert!(board.drc_issues.is_empty());
    assert_eq!(board.tile.inputs["d"].len(), 4);
    assert_eq!(board.tile.inputs["clk"].len(), 1);
    assert_eq!(board.tile.outputs["q"].len(), 4);
}

#[test]
fn custom_only_policy_blocks_combinational_default_synthesis() {
    let xor_blif = "\
.model xor1
.inputs a b
.outputs y
.names a b y
10 1
01 1
.end
";
    let lib = HardwareLibrary::new();
    let strict = BoardSynthesizer::new(&lib, SynthPolicy::custom_only());
    let audit = strict.audit_blif(xor_blif).unwrap();
    assert!(!audit.is_allowed());
    assert!(strict
        .synthesize_blif(xor_blif, "xor1", PlanObjective::Balanced)
        .is_err());

    // Under custom_first(), pure combinational glue is allowed to synthesize.
    let flex = BoardSynthesizer::new(&lib, SynthPolicy::custom_first());
    let board = flex
        .synthesize_blif(xor_blif, "xor1", PlanObjective::Balanced)
        .unwrap();
    assert_eq!(board.default_synthesized.len(), 1);
    assert!(!board.tile.build.cells.is_empty());
}

#[test]
fn invalid_provider_tile_ports_are_rejected() {
    let mut lib = HardwareLibrary::new();
    lib.register_registers(|_req| Ok(Tile::default()));
    let synth = BoardSynthesizer::new(&lib, SynthPolicy::custom_only());
    let err = synth
        .synthesize_blif(REG4_BLIF, "reg4", PlanObjective::Balanced)
        .unwrap_err();
    assert!(
        err.to_string().contains("missing required input port"),
        "unexpected error: {err}"
    );
}

#[test]
fn component_custom_instances_compose_via_autoplan_with_zero_default_synth() {
    let mut top = Component::new("inv_buf_pipe").unwrap();
    let a = top.input("a", 4).unwrap();
    let inv = top
        .custom_instance("u_inv", "inv", [("a", &a)], [("y", 4)], BTreeMap::new())
        .unwrap();
    let buf = top
        .custom_instance(
            "u_buf",
            "buf",
            [("a", inv.output("y").unwrap())],
            [("y", 4)],
            BTreeMap::new(),
        )
        .unwrap();
    top.output("out", buf.output("y").unwrap()).unwrap();

    // Flat BLIF refuses components with custom instances so they cannot silently flatten.
    assert!(top.blif().is_err());

    let mut lib = HardwareLibrary::new();
    lib.register_fn("inv", |req| Ok(custom_inverter_tile(req.width)));
    lib.register_fn("buf", |req| Ok(custom_buffer_tile(req.width)));

    let synth = BoardSynthesizer::new(&lib, SynthPolicy::custom_only());
    let board = synth
        .synthesize_component(&top, PlanObjective::Balanced)
        .unwrap();

    assert!(board.default_synthesized.is_empty());
    assert_eq!(board.custom_instances.len(), 2);
    assert!(board.planned.is_some());
    assert!(
        board.drc_issues.is_empty(),
        "expected 0 DRC issues, got {:?}",
        board.drc_issues
    );

    // Verify hierarchical reuse: the synthesized board itself can be registered as a Tile!
    let mut parent_lib = HardwareLibrary::new();
    parent_lib.register_tile("inv_buf_pipe", board.tile.clone());
    assert!(parent_lib.has("inv_buf_pipe"));

    #[cfg(feature = "mc-tick")]
    {
        use nucleation_hdl::verify::simulate;
        let tile = &board.tile;
        let mut sim = simulate(&tile.build, 1000).unwrap();
        sim.sim.discard_recording();
        for v in 0..16u64 {
            for (bit, &(x, y, z)) in tile.inputs["u_inv.a"].iter().enumerate() {
                let want = ((v >> bit) & 1) != 0;
                if sim.powered(x, y, z).unwrap() != want {
                    sim.use_block(x, y, z);
                }
            }
            assert!(sim.settle(400), "failed to settle for input {v:#x}");
            let got = tile.outputs["u_buf.y"]
                .iter()
                .rev()
                .fold(0u64, |acc, &(x, y, z)| (acc << 1) | u64::from(sim.on(x, y, z)));
            assert_eq!(got, (!v) & 0xF, "mismatch for input {v:#x}");
        }
    }
}
