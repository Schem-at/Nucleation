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

/// Buffers and inverters of any width, without any default synthesis.
fn gate_library() -> HardwareLibrary {
    let mut lib = HardwareLibrary::new();
    lib.register_fn("inv", |req| Ok(custom_inverter_tile(req.width)));
    lib.register_fn("buf", |req| Ok(custom_buffer_tile(req.width)));
    lib
}

fn synthesize(blif: &str) -> Result<nucleation_hdl::synth::SynthesizedBoard, HdlError> {
    let lib = gate_library();
    BoardSynthesizer::new(&lib, SynthPolicy::custom_first()).synthesize_blif(
        blif,
        "board",
        PlanObjective::Balanced,
    )
}

#[test]
fn nested_custom_instances_keep_their_wiring() {
    let mut child = Component::new("child").unwrap();
    let a = child.input("a", 2).unwrap();
    let inv = child
        .custom_instance("u_inv", "inv", [("a", &a)], [("y", 2)], BTreeMap::new())
        .unwrap();
    // A gate behind the macro needs the macro's output wire as well.
    let y = inv.output("y").unwrap();
    let both = child.lut("both", [y[0], y[1]], |[a, b]| a && b).unwrap();
    child.output("y", y).unwrap();
    child.output("all", &[both]).unwrap();

    let mut top = Component::new("top").unwrap();
    let x = top.input("x", 2).unwrap();
    let left = top.instance("left", &child, [("a", &x)]).unwrap();
    top.output("y", left.output("y").unwrap()).unwrap();
    top.output("all", left.output("all").unwrap()).unwrap();

    let custom = &top.custom_instances()[0];
    assert_eq!(custom.name, "left.u_inv");
    assert_eq!(custom.outputs[0].1, left.output("y").unwrap());
    assert_eq!(top.signal("left.u_inv.y[1]"), Some(custom.outputs[0].1[1]));
    let text = top.blif_hierarchical().unwrap();
    assert!(
        text.contains(".subckt inv a[0]=x[0] a[1]=x[1] y[0]=left.u_inv.y[0] y[1]=left.u_inv.y[1]"),
        "{text}"
    );
    assert!(text.contains(".names left.u_inv.y[0] left.u_inv.y[1] left.both"), "{text}");
}

#[test]
fn custom_kinds_are_single_blif_words() {
    for kind in ["", "a b", "a\n.names y", "a#b"] {
        let mut c = Component::new("top").unwrap();
        let a = c.input("a", 1).unwrap();
        assert!(
            c.custom_instance("u", kind, [("a", &a)], [("y", 1)], BTreeMap::new())
                .is_err(),
            "{kind:?}"
        );
    }
}

#[test]
fn opaque_hardware_is_not_simulated_as_zero() {
    let mut c = Component::new("top").unwrap();
    let a = c.input("a", 1).unwrap();
    let inv = c
        .custom_instance("u_inv", "inv", [("a", &a)], [("y", 1)], BTreeMap::new())
        .unwrap();
    c.output("y", inv.output("y").unwrap()).unwrap();
    let err = c.simulator().err().expect("no model of the macro exists");
    assert!(err.to_string().contains("u_inv"), "{err}");
}

#[test]
fn custom_parameters_reach_their_provider() {
    let mut c = Component::new("top").unwrap();
    let a = c.input("a", 1).unwrap();
    let mut last = a.clone();
    for (name, depth) in [("first", "3"), ("second", "7")] {
        let params = BTreeMap::from([("depth".to_string(), depth.to_string())]);
        last = c
            .custom_instance(name, "buf", [("a", &last)], [("y", 1)], params)
            .unwrap()
            .output("y")
            .unwrap()
            .to_vec();
    }
    c.output("y", &last).unwrap();

    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    let mut lib = HardwareLibrary::new();
    lib.register_fn("buf", move |req| {
        log.lock()
            .unwrap()
            .push((req.instance.clone(), req.params.get("depth").cloned()));
        Ok(custom_buffer_tile(req.width))
    });
    BoardSynthesizer::new(&lib, SynthPolicy::custom_only())
        .synthesize_component(&c, PlanObjective::Balanced)
        .unwrap();
    let mut seen = seen.lock().unwrap().clone();
    seen.sort();
    seen.dedup();
    assert_eq!(
        seen,
        [
            ("first".to_string(), Some("3".to_string())),
            ("second".to_string(), Some("7".to_string())),
        ]
    );
}

#[test]
fn aliases_resolve_at_any_depth() {
    let mut text = String::from(".model m\n.inputs x\n.outputs y\n.subckt inv a=x y=n0\n");
    for i in 0..100 {
        text += &format!(".names n{i} n{}\n1 1\n", i + 1);
    }
    text += ".subckt buf a=n100 y=y\n.end\n";
    let board = synthesize(&text).unwrap();
    assert_eq!(board.planned.unwrap().timing.nets().len(), 1);

    let ring = ".model m\n.inputs x\n.outputs y\n.names q p\n1 1\n.names p q\n1 1\n\
                .subckt inv a=x y=y\n.subckt buf a=p y=z\n.end\n";
    let err = synthesize(ring).unwrap_err();
    assert!(err.to_string().contains("combinational loop"), "{err}");
}

#[test]
fn glue_reads_through_aliases() {
    let text = ".model m\n.inputs x b\n.outputs y\n.names x t\n1 1\n.names t b y\n11 1\n.end\n";
    let board = synthesize(text).unwrap();
    assert_eq!(board.tile.inputs.keys().collect::<Vec<_>>(), ["b", "x"]);
}

#[test]
fn macro_inputs_are_wired_or_rejected() {
    // Only half of the driver's bus is read, then the bus is read reversed,
    // then a macro reads its own output.
    for text in [
        ".model m\n.inputs x[0] x[1]\n.outputs y\n\
         .subckt inv a[0]=x[0] a[1]=x[1] y[0]=n[0] y[1]=n[1]\n.subckt buf a=n[1] y=y\n.end\n",
        ".model m\n.inputs x[0] x[1]\n.outputs y[0] y[1]\n\
         .subckt inv a[0]=x[0] a[1]=x[1] y[0]=n[0] y[1]=n[1]\n\
         .subckt buf a[0]=n[1] a[1]=n[0] y[0]=y[0] y[1]=y[1]\n.end\n",
        ".model m\n.inputs x clk\n.outputs q\n.latch q q re clk 0\n.subckt inv a=x y=z\n.end\n",
    ] {
        let mut lib = gate_library();
        lib.register_registers(custom_register_tile);
        let err = BoardSynthesizer::new(&lib, SynthPolicy::custom_first())
            .synthesize_blif(text, "board", PlanObjective::Balanced)
            .unwrap_err();
        assert!(err.to_string().contains("cannot be wired"), "{err}");
    }
}

#[test]
fn undriven_nets_are_errors() {
    for (net, text) in [
        ("y", ".model m\n.inputs x\n.outputs y\n.subckt inv a=x y=z\n.end\n"),
        ("ghost", ".model m\n.inputs x\n.outputs y\n.names x ghost y\n11 1\n.end\n"),
        ("n", ".model m\n.inputs x\n.outputs y\n.subckt inv a[0]=x a[1]=n y[0]=y y[1]=z\n.end\n"),
        ("ghost", ".model m\n.inputs clk\n.outputs q\n.latch ghost q re clk 0\n.end\n"),
    ] {
        let mut lib = gate_library();
        lib.register_registers(custom_register_tile);
        let err = BoardSynthesizer::new(&lib, SynthPolicy::custom_first())
            .synthesize_blif(text, "board", PlanObjective::Balanced)
            .unwrap_err();
        assert!(
            err.to_string().contains("undriven") && err.to_string().contains(net),
            "{err}"
        );
    }
}

#[cfg(feature = "mc-tick")]
#[test]
fn stacked_constant_outputs_hold_their_values() {
    for word in 0..16u32 {
        let mut text = String::from(".model m\n.inputs x\n.outputs y k[0] k[1] k[2] k[3]\n.names x y\n0 1\n");
        for bit in 0..4 {
            text += &format!(".names k[{bit}]\n{}\n", word >> bit & 1);
        }
        text += ".end\n";
        let tile = synthesize(&text).unwrap().tile;
        let sim = nucleation_hdl::verify::simulate(&tile.build, 1000).unwrap();
        let got = tile.outputs["k"]
            .iter()
            .enumerate()
            .fold(0, |acc, (bit, &(x, y, z))| acc | u32::from(sim.on(x, y, z)) << bit);
        assert_eq!(got, word);
    }
}

#[test]
fn a_gated_clock_reaches_its_register() {
    let mut lib = HardwareLibrary::new();
    lib.register_registers(custom_register_tile);
    let synth = BoardSynthesizer::new(&lib, SynthPolicy::custom_first());
    // The second design keeps the glue alive even without the clock gate.
    for extra in ["", "\n.outputs w\n.names en d w\n11 1"] {
        let text = format!(
            ".model m\n.inputs clk en d\n.outputs q{extra}\n.names clk en g\n11 1\n\
             .latch d q re g 0\n.end\n"
        );
        let board = synth
            .synthesize_blif(&text, "board", PlanObjective::Balanced)
            .unwrap();
        assert!(!board.planned.expect("two macros").timing.nets().is_empty());
    }
}

#[test]
fn a_subckt_cannot_drive_a_driven_net() {
    let err = synthesize(
        ".model m\n.inputs x[0] x[1]\n.outputs y\n\
         .subckt inv a[0]=x[0] a[1]=x[1] y[0]=y y[1]=x[0]\n.end\n",
    )
    .unwrap_err();
    assert!(err.to_string().contains("x[0]"), "{err}");
}
