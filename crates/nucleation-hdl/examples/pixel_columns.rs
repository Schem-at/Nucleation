//! A write updates one column. The example attaches indicators to the
//! memory's public contacts, so the library needs no display convention.
use nucleation_hdl::{Hardware, HdlError, Memory};

fn panel(columns: usize, rows: usize) -> Result<Hardware, HdlError> {
    let frame = Memory::ram()
        .word_width(rows)
        .depth(columns)
        .parallel_outputs()
        .build()?;
    Ok(frame.map_tile(|mut tile| {
        for &(x, y, z) in tile.outputs.values().flatten() {
            let pixel = (x, y, z + 1);
            if tile
                .build
                .cells
                .insert(pixel, "minecraft:redstone_lamp[lit=false]".into())
                .is_some()
            {
                return Err(HdlError::Layout(format!("occupied pixel at {pixel:?}")));
            }
        }
        Ok(tile)
    }))
}

fn main() -> Result<(), HdlError> {
    let display = panel(8, 8)?;
    let tile = display.tile()?;
    println!(
        "{} visible columns in {} blocks",
        tile.outputs.len(),
        tile.build.cells.len()
    );
    Ok(())
}

#[cfg(all(test, feature = "mc-tick"))]
mod tests {
    use super::*;
    use nucleation_hdl::verify::simulate;

    #[test]
    fn column_writes_leave_neighbors_lit() {
        let tile = panel(8, 8).unwrap().tile().unwrap();
        let mut sim = simulate(&tile.build, 1000).unwrap();
        let mut pixels = [0u8; 8];
        for col in (0..8).chain((0..8).rev()) {
            let data = !pixels[col] ^ (1 << col);
            pixels[col] = data;
            for (pin, n) in [("data", data), ("write_addr", col as u8), ("enable", 1)] {
                for (i, &(x, y, z)) in tile.inputs[pin].iter().enumerate() {
                    if sim.powered(x, y, z).unwrap() != (n >> i & 1 != 0) {
                        sim.use_block(x, y, z);
                    }
                }
            }
            assert!(sim.settle(1000));
            let (x, y, z) = tile.inputs["clk"][0];
            for _ in 0..2 {
                sim.use_block(x, y, z);
                assert!(sim.settle(1000));
            }
            for (c, &word) in pixels.iter().enumerate() {
                for (i, &(x, y, z)) in tile.outputs[&format!("q{c}")].iter().enumerate() {
                    let lit = word >> i & 1 != 0;
                    assert_eq!(sim.on(x, y, z), lit);
                    assert_eq!(
                        sim.block(x, y, z + 1),
                        format!("minecraft:redstone_lamp[lit={lit}]")
                    );
                }
            }
        }
    }
}
