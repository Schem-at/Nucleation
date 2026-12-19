//! Tests for the [`Hardware`] and [`Tile`] procedural composition interface.
use nucleation_hdl::{
    blif::{fold, parse_blif},
    components::Component,
    pla::{DUST, LEVER_OFF},
    Hardware, HdlError, Tile,
};
use std::collections::HashMap;

fn eval_comb(text: &str, pins: &[(&str, u64)]) -> HashMap<String, u64> {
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
    for (net, (args, tt, _)) in nodes {
        let index = args.iter().rev().fold(0, |i, a| 2 * i + values[a] as usize);
        values.insert(net, tt[index] as u8);
    }
    let mut out = HashMap::new();
    for name in blif.outputs {
        let (pin, i) = split(&name);
        *out.entry(pin).or_insert(0) |= (values[&name] as u64) << i;
    }
    out
}

/// Build a small reusable N-bit procedural inverter pairing a [`Component`]
/// netlist with a physical [`Tile`] implementation.
fn inverter(width: usize) -> Result<Hardware, HdlError> {
    let mut c = Component::new("inverter")?;
    let input = c.input("a", width)?;
    let mut out = Vec::with_capacity(width);
    for (i, bit) in input.into_iter().enumerate() {
        out.push(c.lut(&format!("inv{i}"), [bit], |[x]| !x)?);
    }
    c.output("y", &out)?;
    Hardware::new(c, move || {
        let mut t = Tile::default();
        for i in 0..width {
            let y = (i as i32) * 2;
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
            t.build.force(3, y, 0, DUST);
            t.build.labels.insert((3, y, 0), format!("y[{i}]"));
            t.inputs.entry("a".into()).or_default().push((0, y, 0));
            t.outputs.entry("y".into()).or_default().push((3, y, 0));
        }
        Ok(t)
    })
}

#[test]
fn hardware_can_be_instantiated_multiple_times_in_blif() -> Result<(), HdlError> {
    let inv = inverter(3)?;
    let mut top = Component::new("double_inv")?;
    let a = top.input("a", 3)?;
    let first = top.instance("u0", &inv, [("a", &a)])?;
    let second = top.instance("u1", &inv, [("a", first.output("y")?)])?;
    top.output("mid", first.output("y")?)?;
    top.output("out", second.output("y")?)?;
    let text = top.blif()?;
    for v in 0..8u64 {
        let res = eval_comb(&text, &[("a", v)]);
        assert_eq!(res["mid"], (!v) & 7);
        assert_eq!(res["out"], v);
    }
    Ok(())
}

#[test]
fn rejects_incomplete_or_mismatched_physical_interfaces() -> Result<(), HdlError> {
    let wire1 = || -> Result<Component, HdlError> {
        let mut c = Component::new("wire1")?;
        let a = c.input("a", 1)?;
        c.output("y", &a)?;
        Ok(c)
    };

    // Empty tile fails port check.
    let empty = Hardware::new(wire1()?, || Ok(Tile::default()))?;
    assert!(empty.tile().is_err());

    // Output pointing to a non-dust block fails port check.
    let bad_output = Hardware::new(wire1()?, || {
        let mut t = Tile::default();
        t.build.force(0, 0, 0, LEVER_OFF);
        t.build.force(1, 0, 0, "minecraft:stone");
        t.inputs.insert("a".into(), vec![(0, 0, 0)]);
        t.outputs.insert("y".into(), vec![(1, 0, 0)]);
        Ok(t)
    })?;
    assert!(bad_output.tile().is_err());

    // map_tile re-checks ports after decorating.
    let decorated = inverter(2)?.map_tile(|mut t| {
        t.build.force(0, -1, 0, "minecraft:stone");
        Ok(t)
    });
    let tile = decorated.tile()?;
    assert!(tile.build.cells.contains_key(&(0, -1, 0)));
    Ok(())
}

#[test]
fn tile_place_is_atomic_on_error_and_translates_contacts() -> Result<(), HdlError> {
    let mut parent = Tile::default();
    let unit = inverter(2)?.tile()?;
    parent.place("left", &unit, (0, 0, 0))?;
    let before = parent.build.cells.clone();
    for (name, offset) in [
        ("overlap", (1, 0, 0)),
        ("left", (20, 0, 0)),
        ("overflow", (0, i32::MAX, 0)),
        ("", (20, 0, 0)),
        ("bad.name", (20, 0, 0)),
    ] {
        assert!(parent.place(name, &unit, offset).is_err());
        assert_eq!(parent.build.cells, before);
    }
    parent.place("right", &unit, (10, 0, 0))?;
    assert_eq!(
        parent.outputs["right.y"][0].0,
        parent.outputs["left.y"][0].0 + 10
    );
    assert_eq!(parent.build.labels.get(&(13, 0, 0)).map(String::as_str), Some("right.y[0]"));
    Ok(())
}

#[cfg(feature = "mc-tick")]
#[test]
fn composed_procedural_hardware_simulates_in_mc_tick() -> Result<(), HdlError> {
    let inv = inverter(3)?.tile()?;
    let mut board = Tile::default();
    board.place("u0", &inv, (0, 0, 0))?;
    board.place("u1", &inv, (0, 0, 4))?;

    let mut sim = nucleation_hdl::verify::simulate(&board.build, 400).unwrap();
    for v in 0..8u64 {
        for (bit, &(x, y, z)) in board.inputs["u0.a"].iter().enumerate() {
            let want = (v >> bit) & 1 != 0;
            if sim.powered(x, y, z).unwrap() != want {
                sim.use_block(x, y, z);
            }
        }
        assert!(sim.settle(200));
        let got = board.outputs["u0.y"]
            .iter()
            .rev()
            .fold(0u64, |acc, &(x, y, z)| (acc << 1) | u64::from(sim.on(x, y, z)));
        assert_eq!(got, (!v) & 7);
    }
    Ok(())
}
