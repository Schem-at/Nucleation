//! A 32×32 or 64×64 display behind 16 byte-wide output ports.
//! The last byte of each row clocks a word into the frame RAM. A write
//! to 0xff also advances the page counter, wrapping after the last row.
use super::{
    cpu::SCREEN,
    logic::{Byte, Logic},
};
use nucleation_hdl::{components::Bit, Hardware, HdlError, Memory};

pub mod shift;

pub fn panel(size: usize) -> Result<Hardware, HdlError> {
    if !matches!(size, 32 | 64) {
        return Err(HdlError::Unsupported(
            "display size must be 32 or 64".into(),
        ));
    }
    Ok(Memory::ram()
        .depth(size)
        .word_width(size)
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

fn row_bus(
    l: &mut Logic,
    ports: &[(Bit, Byte)],
    data: Byte,
    size: usize,
) -> (Bit, Vec<Bit>, Vec<Bit>) {
    assert_eq!(ports.len(), 256 - SCREEN as usize);

    let bytes = size / 8;
    let rows = ports.chunks_exact(bytes);
    let strobe: Vec<_> = rows.map(|row| row[bytes - 1].0).collect();
    let en = l.or(&strobe);

    // A page contains four 32-bit rows or two 64-bit rows. Its last
    // strobe writes at the old address and advances the high bits.
    let pages = size / strobe.len();
    let page =
        l.c.state("page", l.clk, &vec![false; pages.ilog2() as usize])
            .unwrap();
    let mut carry = *strobe.last().unwrap();
    let mut next = Vec::with_capacity(page.len());
    for &q in &page {
        next.push(l.xor(q, carry));
        carry = l.and(q, carry);
    }
    l.c.next(&page, &next).unwrap();
    let mut addr = Vec::new();
    for bit in 0..strobe.len().ilog2() {
        let terms: Vec<_> = strobe
            .iter()
            .enumerate()
            .filter(|(row, _)| row & (1 << bit) != 0)
            .map(|(_, &s)| s)
            .collect();
        addr.push(l.or(&terms));
    }
    addr.extend_from_slice(&page);

    // The last byte arrives on this very edge. Bypass its staging latch.
    // Pixel zero is the most significant bit of the first byte.
    let mut line = Vec::with_capacity(size);
    for i in 0..bytes - 1 {
        let words: Vec<_> = strobe
            .iter()
            .enumerate()
            .map(|(row, &s)| (s, ports[bytes * row + i].1))
            .collect();
        line.extend(l.bus(&words).into_iter().rev());
    }
    line.extend(data.into_iter().rev());
    (en, addr, line)
}

pub fn attach(l: &mut Logic, ports: &[(Bit, Byte)], data: Byte, size: usize) {
    let (en, addr, line) = row_bus(l, ports, data, size);
    let array = panel(size).unwrap();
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
    let mut screen = Vec::with_capacity(size * size);
    for j in 0..size {
        screen.extend_from_slice(memory.output(&format!("q{j}")).unwrap());
    }
    l.c.output("screen", &screen).unwrap();
}

#[cfg(feature = "mc-tick")]
pub fn replay(transfers: &[(u8, u64)], size: usize) -> Result<(), String> {
    use nucleation_hdl::verify::simulate;
    let tile = panel(size)
        .and_then(|p| p.tile())
        .map_err(|e| e.to_string())?;
    let mut sim = simulate(&tile.build, 1000)?;
    sim.sim.discard_recording();
    let mut rows = vec![0u64; size];
    let (x, y, z) = tile.inputs["clk"][0];
    let start = sim.sim.tick_count();
    for &(addr, data) in transfers {
        if usize::from(addr) >= size || (size < 64 && data >> size != 0) {
            return Err(format!(
                "display write ({addr}, {data:#x}) exceeds {size}×{size}"
            ));
        }
        for (name, value) in [
            ("write_addr", u64::from(addr)),
            ("data", data),
            ("enable", 1),
        ] {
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
        rows[usize::from(addr)] = data;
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

#[cfg(feature = "mc-tick")]
mod port;
#[cfg(feature = "mc-tick")]
pub use port::replay_writes;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_strobes_byte_order_and_page_wrap() -> Result<(), HdlError> {
        for size in [32, 64] {
            let mut l = Logic::new();
            let data = l.c.input("data", 8)?.try_into().unwrap();
            let mut ports = Vec::new();
            for (i, en) in l.c.input("write", 16)?.into_iter().enumerate() {
                let q = l.state(&format!("port{i}"));
                let next = l.mux(en, q, data);
                l.c.next(&q, &next)?;
                ports.push((en, q));
            }
            attach(&mut l, &ports, data, size);
            let mut s = l.c.simulator()?;
            let bytes = size / 8;
            for row in 0..=size {
                let mut word = 0u64;
                for i in 0..bytes {
                    let port = (row * bytes + i) % 16;
                    let b = (row * 37 + i * 29 + 1) as u8;
                    word |= u64::from(b.reverse_bits()) << (8 * i);
                    s.drive("write", 1 << port)?;
                    s.drive("data", u64::from(b))?;
                    assert_eq!(s.read("panel.enable")?, u64::from(i + 1 == bytes));
                    if i + 1 == bytes {
                        assert_eq!(s.read("panel.write_addr")?, (row % size) as u64);
                        assert_eq!(s.read("panel.data")?, word);
                    }
                    s.tick();
                }
                s.drive("write", 0)?;
                s.drive("data", 0)?;
                assert_eq!(s.read("panel.enable")?, 0);
                s.tick();
                assert_eq!(s.read(&format!("panel.q{}", row % size))?, word);
            }
        }
        Ok(())
    }

    #[cfg(feature = "mc-tick")]
    #[test]
    fn physical_panel_corners_and_overwrites() -> Result<(), String> {
        for size in [32, 64] {
            let bottom = size as u8 - 1;
            let full = u64::MAX >> (64 - size);
            replay(
                &[
                    (bottom, full),
                    (0, 1 | (1 << bottom)),
                    (bottom / 2, full & 0x5555_5555_5555_5555),
                    (bottom, 0),
                    (0, 1 << bottom),
                    (bottom, 1),
                ],
                size,
            )?;
        }
        Ok(())
    }
}
