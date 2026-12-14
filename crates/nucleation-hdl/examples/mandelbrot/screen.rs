//! A scanned 32 by 32 display. Four consecutive bytes make a line.
//! Writing the last byte of a line strobes the frame RAM. Writing the
//! last byte of a page also advances a modulo-eight page counter.
use super::{
    cpu::SCREEN,
    logic::{Byte, Logic},
};
use nucleation_hdl::{components::Bit, Hardware, HdlError, Memory};

pub fn panel() -> Result<Hardware, HdlError> {
    Ok(Memory::ram()
        .depth(32)
        .word_width(32)
        .parallel_outputs()
        .build()?
        .map_tile(|mut tile| {
            for &(x, y, z) in tile.outputs.values().flatten() {
                if tile
                    .build
                    .cells
                    .insert((x, y, z + 1), "minecraft:redstone_lamp[lit=false]".into())
                    .is_some()
                {
                    return Err(HdlError::Layout("display tap collision".into()));
                }
            }
            Ok(tile)
        }))
}

pub fn attach(l: &mut Logic, ports: &[(Bit, Byte)], data: Byte) {
    assert_eq!(ports.len(), 256 - SCREEN as usize);
    let page = l.state::<3>("page");
    let mut carry = ports[15].0;
    let next = page.map(|q| {
        let bit = l.xor(q, carry);
        carry = l.and(q, carry);
        bit
    });
    l.c.next(&page, &next).unwrap();
    let strobe = [ports[3].0, ports[7].0, ports[11].0, ports[15].0];
    let en = l.or(&strobe);
    let addr = [
        l.or(&[strobe[1], strobe[3]]),
        l.or(&[strobe[2], strobe[3]]),
        page[0],
        page[1],
        page[2],
    ];
    // The final byte arrives on this very edge. Bypass its staging latch.
    let mut line = Vec::new();
    for i in 0..3 {
        let words: Vec<_> = (0..4).map(|r| (strobe[r], ports[4 * r + i].1)).collect();
        line.extend(l.bus(&words).into_iter().rev());
    }
    line.extend(data.into_iter().rev());
    let array = panel().unwrap();
    let memory =
        l.c.instance(
            "panel",
            &array,
            [
                ("clk", &[l.clk][..]),
                ("write_addr", &addr),
                ("data", &line),
                ("enable", &[en]),
            ],
        )
        .unwrap();
    let mut screen = Vec::new();
    for j in 0..32 {
        screen.extend_from_slice(memory.output(&format!("q{j}")).unwrap());
    }
    l.c.output("screen", &screen).unwrap();
}

#[cfg(feature = "mc-tick")]
pub fn replay(transfers: &[(u8, u32)]) -> Result<(), String> {
    use nucleation_hdl::verify::simulate;
    let tile = panel().and_then(|p| p.tile()).map_err(|e| e.to_string())?;
    let mut sim = simulate(&tile.build, 1000)?;
    sim.sim.discard_recording();
    let mut rows = [0u32; 32];
    let (x, y, z) = tile.inputs["clk"][0];
    let start = sim.sim.tick_count();
    for &(addr, data) in transfers {
        for (name, value) in [("write_addr", addr as u32), ("data", data), ("enable", 1)] {
            for (i, &(x, y, z)) in tile.inputs[name].iter().enumerate() {
                if sim.powered(x, y, z).unwrap() != (value >> i & 1 != 0) {
                    sim.use_block(x, y, z);
                }
            }
        }
        if !sim.settle(1000) {
            return Err("display inputs did not settle".into());
        }
        for _ in 0..2 {
            sim.use_block(x, y, z);
            if !sim.settle(1000) {
                return Err("display clock did not settle".into());
            }
        }
        rows[addr as usize] = data;
        for (row, word) in rows.iter().enumerate() {
            for (i, &(x, y, z)) in tile.outputs[&format!("q{row}")].iter().enumerate() {
                let on = word >> i & 1 != 0;
                let state = if on {
                    "minecraft:redstone_lamp[lit=true]"
                } else {
                    "minecraft:redstone_lamp[lit=false]"
                };
                assert_eq!(
                    sim.block(x, y, z + 1),
                    state,
                    "lamp ({i},{row}) after line {addr}"
                );
            }
        }
    }
    println!(
        "Display replay verified {} transfers on {} physical blocks in {} game ticks",
        transfers.len(),
        tile.build.cells.len(),
        sim.sim.tick_count() - start
    );
    Ok(())
}
