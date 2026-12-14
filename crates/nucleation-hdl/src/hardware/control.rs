//! Two parallel control layers below a decoded register file. Restore at
//! the west end of each line and climb back to the native input contacts.
use super::Point;
use crate::{
    pla::{repeater, DUST},
    Build, HdlError,
};
use std::collections::BTreeMap;

pub(super) fn pins(address_bits: usize) -> BTreeMap<String, Vec<(i32, i32)>> {
    let bus = |start, step, row| {
        (0..address_bits)
            .map(|i| (start + step * i as i32, row))
            .collect()
    };
    BTreeMap::from([
        ("clk".into(), vec![(0, -5)]),
        ("enable".into(), vec![(1, -5)]),
        ("write_addr".into(), bus(2, 1, -5)),
        ("read_addr0".into(), bus(1, 1, -4)),
        ("read_addr1".into(), bus(-1, -1, -4)),
    ])
}

fn on(build: &mut Build, (x, y, z): Point, state: &str) -> Result<(), HdlError> {
    for (p, block) in [((x, y - 1, z), "minecraft:glass"), ((x, y, z), state)] {
        if build.cells.contains_key(&p) {
            return Err(HdlError::Layout(format!("control wire collision at {p:?}")));
        }
        build.cells.insert(p, block.to_owned());
    }
    Ok(())
}

fn line(
    build: &mut Build,
    source: Point,
    target: Point,
    clock: bool,
    offset: bool,
) -> Result<(), HdlError> {
    let (_, y, mut z) = source;
    let (end, top, pin_z) = target;
    // Shift the positive read lines one cell so their risers sit midway
    // between the write lines, leaving an air gap on each side.
    let lane = pin_z + i32::from(offset);
    let tower = end - 2 + i32::from(offset);
    let lead = if end > -24 { 10 } else { 20 };
    let shifts = 4 * (lead / 10);
    if end > -14 || top != y + 15 || (lane - z).abs() > shifts {
        return Err(HdlError::Layout(format!(
            "unreachable control contact {source:?} to {target:?}"
        )));
    }
    let west = repeater("east");
    if !clock {
        build.cells.remove(&source);
    }
    let launch = if clock { 1 } else { 0 };
    on(build, (-launch, y, z), &west)?;
    // Compress six-block panel spacing to the decoder pitch. Four
    // sideways steps and ten forward steps fit between restorers.
    for d in launch + 1..=lead {
        on(build, (-d, y, z), if d % 10 == 0 { &west } else { DUST })?;
        if (3..=6).contains(&(d % 10)) && z != lane {
            z += (lane - z).signum();
            on(build, (-d, y, z), DUST)?;
        }
    }
    // All lines use the same number of repeaters. A run between two
    // diodes can span 16 blocks with 15 dust. Raise the last diode one
    // step to leave exactly 15 dust for the glass return.
    let longest = -end + 1 - lead;
    let distance = longest - i32::from(offset);
    let sections = (longest + 15) / 16;
    for i in 1..=sections {
        let prev = lead + (i - 1) * distance / sections;
        let next = lead + i * distance / sections;
        let step = i == sections;
        for d in prev + 1..next {
            on(build, (-d, y + i32::from(step && d + 1 == next), z), DUST)?;
        }
        on(build, (-next, y + i32::from(step), z), &west)?;
    }
    for rise in 0..14 {
        on(build, (tower - rise % 2, y + 1 + rise, z), DUST)?;
    }
    on(build, (end - 2, top, pin_z), DUST)?;
    on(build, (end - 1, top, pin_z), &repeater("west"))?;
    // Dust also feeds the clock pulse generator's delayed side branch.
    build.cells.insert(target, DUST.into());
    Ok(())
}

pub(super) fn route(
    build: &mut Build,
    from: &BTreeMap<String, Vec<Point>>,
    to: &BTreeMap<String, Vec<Point>>,
) -> Result<(), HdlError> {
    let bits = to.get("write_addr").map_or(0, Vec::len);
    if !(1..=4).contains(&bits) {
        return Err(HdlError::Unsupported(
            "register control requires 1 to 4 address bits".into(),
        ));
    }
    for (name, layout) in pins(bits) {
        let a = from.get(&name).map(Vec::as_slice).unwrap_or_default();
        let b = to.get(&name).map(Vec::as_slice).unwrap_or_default();
        if a.len() != layout.len() || b.len() != layout.len() {
            return Err(HdlError::Layout(format!("wrong control width for {name}")));
        }
        for ((&source, &target), (col, row)) in a.iter().zip(b).zip(layout) {
            let clock = name == "clk";
            let expected = if clock {
                "minecraft:lever["
            } else {
                "minecraft:redstone_lamp["
            };
            if source != (0, row * 6, col * 6)
                || !build
                    .cells
                    .get(&source)
                    .is_some_and(|s| s.starts_with(expected))
                || !build
                    .cells
                    .get(&target)
                    .is_some_and(|s| s.starts_with("minecraft:lever["))
            {
                return Err(HdlError::Layout(format!(
                    "invalid {name} contact {source:?} to {target:?}"
                )));
            }
            line(build, source, target, clock, name == "read_addr0")?;
        }
    }
    Ok(())
}
