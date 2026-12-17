//! Public structural builders and procedural implementations.
use nucleation_hdl::{
    blif::{fold, parse_blif},
    components::Component,
    Alu, Hardware, HdlError, Memory, Tile,
};
use std::collections::HashMap;

// Evaluate one edge directly in the exported netlist. Current outputs
// and next state are deliberately observed on opposite sides of the cut.
fn step(text: &str, pins: &[(&str, u64)], state: &mut [u8]) -> HashMap<String, u64> {
    let blif = parse_blif(text).unwrap();
    let (nodes, mut values) = fold(&blif).unwrap();
    let split = |n: &str| {
        if let Some((a, b)) = n.split_once('[') {
            (
                a.to_owned(),
                b.trim_end_matches(']').parse::<usize>().unwrap(),
            )
        } else {
            (n.to_owned(), 0)
        }
    };
    for name in blif.inputs {
        let (pin, i) = split(&name);
        let v = pins.iter().find(|(n, _)| *n == pin).map_or(0, |p| p.1);
        values.insert(name, ((v >> i) & 1) as u8);
    }
    assert_eq!(state.len(), blif.latches.len());
    for (ff, v) in blif.latches.iter().zip(state.iter()) {
        values.insert(ff.output.clone(), *v);
    }
    for (net, (args, tt, _)) in nodes {
        let index = args.iter().rev().fold(0, |i, a| 2 * i + values[a] as usize);
        values.insert(net, tt[index] as u8);
    }
    for (ff, v) in blif.latches.iter().zip(state) {
        *v = values[&ff.input];
    }
    let mut out = HashMap::new();
    for name in blif.outputs {
        let (pin, i) = split(&name);
        *out.entry(pin).or_insert(0) |= (values[&name] as u64) << i;
    }
    out
}

#[test]
fn structural_ports_and_priority() -> Result<(), HdlError> {
    let ram = Memory::ram()
        .depth(3)
        .word_width(3)
        .read_ports(2)
        .write_ports(2)
        .build()?;
    let text = ram.blif()?;
    let mut q = [0; 9];
    let inputs = [
        ("read_addr0", 1),
        ("read_addr1", 2),
        ("write_addr0", 1),
        ("write_addr1", 2),
        ("enable0", 1),
        ("enable1", 1),
        ("data0", 4),
        ("data1", 5),
    ];
    assert_eq!(step(&text, &inputs, &mut q)["q0"], 0);
    let mut same = inputs;
    same[3].1 = 1;
    let out = step(&text, &same, &mut q);
    assert_eq!((out["q0"], out["q1"]), (4, 5));
    let mut bad = same;
    bad[2].1 = 3;
    bad[3].1 = 3;
    bad[1].1 = 3;
    let out = step(&text, &bad, &mut q);
    assert_eq!((out["q0"], out["q1"]), (5, 0));
    assert_eq!(step(&text, &inputs, &mut q)["q1"], 5);
    assert!(matches!(ram.tile(), Err(HdlError::Unsupported(_))));
    Ok(())
}

#[test]
fn a_rom_can_be_instantiated_multiple_times() -> Result<(), HdlError> {
    let rom = Memory::rom([1, 6, 5]).word_width(3).build()?;
    let mut c = Component::new("lookup")?;
    for i in 0..2 {
        let a = c.input(&format!("index{i}"), 2)?;
        let lookup = c.instance(&format!("table{i}"), &rom, [("read_addr0", &a)])?;
        c.output(&format!("value{i}"), lookup.output("q0")?)?;
    }
    let text = c.blif()?;
    for (i, n) in [1, 6, 5, 0].into_iter().enumerate() {
        let out = step(&text, &[("index0", i as u64), ("index1", 1)], &mut []);
        assert_eq!((out["value0"], out["value1"]), (n, 6));
    }
    Ok(())
}

#[test]
fn rejects_invalid_shapes_and_incomplete_physical_interfaces() -> Result<(), HdlError> {
    for spec in [
        Memory::rom([]),
        Memory::rom([8]).word_width(3),
        Memory::rom([1, 2]).depth(1),
        Memory::rom([0]).write_ports(1),
        Memory::register().read_ports(0),
        Memory::ram().write_ports(0),
        Memory::ram().word_width(0),
        Memory::ram().depth(usize::MAX),
    ] {
        assert!(spec.build().is_err());
    }
    assert!(Alu::new().word_width(0).build().is_err());
    assert!(Memory::register_file()
        .build_with(Alu::new().build()?, &["a", "a"], "y")
        .is_err());
    let mut c = Component::new("custom")?;
    let bus = c.input("a", 1)?;
    c.output("b", &bus)?;
    let broken = Hardware::new(c, || Ok(Tile::default()))?;
    assert!(broken.tile().is_err());
    Ok(())
}

#[test]
fn assembly_is_checked_before_any_mutation() -> Result<(), HdlError> {
    let mut parent = Tile::default();
    let reg = Memory::register().word_width(2).build()?.tile()?;
    parent.place("left", &reg, (0, 0, 0))?;
    let before = parent.build.cells.clone();
    for (name, offset) in [
        ("right", (0, 0, 1)),
        ("left", (999, 0, 0)),
        ("high", (0, i32::MAX, 0)),
    ] {
        assert!(parent.place(name, &reg, offset).is_err());
        assert_eq!(parent.build.cells, before);
    }
    parent.place("right", &reg, (60, 0, 0))?;
    assert_eq!(
        parent.outputs["right.q0"][0].0,
        parent.outputs["left.q0"][0].0 + 60
    );
    Ok(())
}

#[cfg(feature = "mc-tick")]
#[test]
fn feedback_register_file_runs_in_redstone() -> Result<(), HdlError> {
    use nucleation_hdl::verify::{simulate, Sim};
    for width in [1, 4, 8, 16] {
        let unit = Memory::register_file().word_width(width).build_with(
            Alu::new().word_width(width).build()?,
            &["a", "b"],
            "y",
        )?;
        let text = unit.blif()?;
        let tile = unit.tile()?;
        eprintln!(
            "feedback {width} {:?} {}",
            tile.build.bounds(),
            tile.build.cells.len()
        );
        let mut s = simulate(&tile.build, 10_000).unwrap();
        s.sim.discard_recording();
        let drive = |s: &mut Sim, name: &str, n: u64| {
            for (j, &(x, y, z)) in tile.inputs[name].iter().enumerate() {
                if s.powered(x, y, z).unwrap() != (n >> j & 1 != 0) {
                    s.use_block(x, y, z);
                }
            }
        };
        let read = |s: &Sim, name: &str| {
            tile.outputs[name]
                .iter()
                .rev()
                .fold(0, |a, &(x, y, z)| a * 2 + u64::from(s.on(x, y, z)))
        };
        let mut state = vec![0; 4 * width];
        let mut seed = 7741u64;
        // XNOR zero gives all ones. The second operation generates one
        // through a full-width subtraction. Follow with an in-place update.
        for i in 0..48 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let (a, b, d, op, enable) = match i {
                0 => (0, 0, 3, 3, 1),
                1 => (0, 3, 1, 1, 1),
                2 => (1, 1, 1, 0, 1),
                3 => (1, 3, 2, 2, 1),
                _ => (
                    seed >> 9 & 3,
                    seed >> 16 & 3,
                    seed >> 29 & 3,
                    seed >> 38 & 7,
                    u64::from(i % 7 != 0),
                ),
            };
            let pins = [
                ("read_addr0", a),
                ("read_addr1", b),
                ("write_addr", d),
                ("enable", enable),
                ("op_sub", op & 1),
                ("op_logic", op >> 1 & 1),
                ("op_copy", op >> 2 & 1),
            ];
            for (name, v) in pins {
                drive(&mut s, name, v);
            }
            assert!(s.settle(1000));
            let out = step(&text, &pins, &mut state);
            for name in ["q0", "q1", "op_y"] {
                assert_eq!(
                    read(&s, name),
                    out[name],
                    "width {width}, step {i}, {name} {pins:?}"
                );
            }
            drive(&mut s, "clk", 1);
            assert!(s.settle(1000));
            drive(&mut s, "clk", 0);
            assert!(s.settle(1000));
            for (name, row) in [("q0", a), ("q1", b)] {
                let word = &state[row as usize * width..][..width];
                let want = word.iter().rev().fold(0, |a, &b| a * 2 + u64::from(b));
                assert_eq!(
                    read(&s, name),
                    want,
                    "after width {width}, step {i}, {name} {pins:?}"
                );
            }
        }
    }
    Ok(())
}

/// A custom component has no special case in the RAM or ALU generators.
/// Toggle a three-bit register by returning a procedural inverter's output.
#[cfg(feature = "mc-tick")]
#[test]
fn custom_word_function_can_drive_a_register() -> Result<(), HdlError> {
    let mut c = Component::new("complement")?;
    let input = c.input("previous", 3)?;
    let mut out = Vec::new();
    for (i, v) in input.into_iter().enumerate() {
        out.push(c.lut(&format!("inv{i}"), [v], |[x]| !x)?);
    }
    c.output("updated", &out)?;
    let inv = Hardware::new(c, || {
        let mut t = Tile::default();
        for y in [0, 2, 4] {
            t.build.force(
                0,
                y,
                0,
                "minecraft:lever[face=wall,facing=west,powered=false]",
            );
            t.build.force(1, y, 0, "minecraft:stone");
            t.build.force(
                2,
                y,
                0,
                "minecraft:redstone_wall_torch[facing=east,lit=true]",
            );
            t.build.force(3, y - 1, 0, "minecraft:glass");
            t.build.force(3, y, 0, nucleation_hdl::pla::DUST);
            t.inputs
                .entry("previous".into())
                .or_default()
                .push((0, y, 0));
            t.outputs
                .entry("updated".into())
                .or_default()
                .push((3, y, 0));
        }
        Ok(t)
    })?;
    let tile = Memory::register()
        .word_width(3)
        .build_with(inv, &["previous"], "updated")?
        .tile()?;
    let mut s = nucleation_hdl::verify::simulate(&tile.build, 1000).unwrap();
    let (x, y, z) = tile.inputs["enable"][0];
    s.use_block(x, y, z);
    assert!(s.settle(1000));
    let (x, y, z) = tile.inputs["clk"][0];
    for expected in [true, false, true, false] {
        for _ in 0..2 {
            s.use_block(x, y, z);
            assert!(s.settle(1000));
        }
        for &(u, v, w) in &tile.outputs["q0"] {
            assert_eq!(s.on(u, v, w), expected);
        }
    }
    Ok(())
}
