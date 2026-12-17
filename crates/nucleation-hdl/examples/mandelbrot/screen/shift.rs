//! The panel clocks once per completed word on the display bus. The
//! controller address is irrelevant to a shift register. Only order matters.
use nucleation_hdl::ShiftDisplay;

/// Clock the structural panel and pack its visible pixels into ordinary
/// image rows, MSB first. This also handles partial and scrolling updates.
pub fn raster(transfers: &[(u8, u64)], size: usize) -> Result<Vec<u8>, String> {
    let hw = ShiftDisplay::new(size, size)
        .build()
        .map_err(|e| e.to_string())?;
    let mut sim = hw.simulator().map_err(|e| e.to_string())?;
    for &(_, data) in transfers {
        sim.drive("data", data).map_err(|e| e.to_string())?;
        sim.tick();
    }
    let stride = size.div_ceil(8);
    let mut image = vec![0; size * stride];
    for col in 0..size {
        let word = !sim.read(&format!("dark{col}")).map_err(|e| e.to_string())?;
        for row in 0..size {
            if word >> row & 1 != 0 {
                image[row * stride + col / 8] |= 128 >> (col % 8);
            }
        }
    }
    Ok(image)
}

#[cfg(feature = "mc-tick")]
pub fn replay(transfers: &[(u8, u64)], size: usize) -> Result<(), String> {
    use nucleation_hdl::verify::simulate;
    let panel = ShiftDisplay::new(size, size);
    let tile = panel
        .build()
        .and_then(|hw| hw.tile())
        .map_err(|e| e.to_string())?;
    let mut sim = simulate(&tile.build, 500)?;
    sim.sim.discard_recording();
    let start = sim.sim.tick_count();
    let now = std::time::Instant::now();
    let (cx, cy, cz) = tile.inputs["clk"][0];
    let mut rows = vec![0u64; size];
    // Verify the empty panel and then every settled column, including
    // earlier data that must survive propagation of the release pulse.
    for step in 0..=transfers.len() {
        if step != 0 {
            let data = transfers[step - 1].1;
            for (i, &(x, y, z)) in tile.inputs["data"].iter().enumerate() {
                let bit = data >> i & 1;
                rows[i] = (rows[i] << 1) | bit;
                if sim.powered(x, y, z).unwrap() != (bit != 0) {
                    sim.use_block(x, y, z);
                }
            }
            if !sim.settle(500) {
                return Err(format!("column {step} data did not settle"));
            }
            for _ in 0..2 {
                sim.use_block(cx, cy, cz);
                if !sim.settle(500) {
                    return Err(format!("column {step} clock did not settle"));
                }
            }
        }
        for (row, &bits) in rows.iter().enumerate() {
            for col in 0..size {
                let lit = bits >> col & 1 != 0;
                let lamps = panel.pixel(col, row).unwrap();
                let (x, y, _) = lamps[2];
                if sim.powered(x, y, 0) != Some(lit) || !sim.block(x, y, 0).contains("locked=true")
                {
                    return Err(format!("bad latch ({col},{row}) after {step} shifts"));
                }
                let state = if lit {
                    "minecraft:redstone_lamp[lit=true]"
                } else {
                    "minecraft:redstone_lamp[lit=false]"
                };
                for (x, y, z) in lamps {
                    if sim.block(x, y, z) != state {
                        return Err(format!("bad lamp ({x},{y},{z}) after {step} shifts"));
                    }
                }
            }
        }
    }
    println!(
        "Checked {} latches and {} lamps over {} shifts on {} blocks in {} game ticks ({:.3?})",
        size * size,
        4 * size * size,
        transfers.len(),
        tile.build.cells.len(),
        sim.sim.tick_count() - start,
        now.elapsed()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shift_order_and_wrap_ignore_the_address() {
        let mut input = vec![(0, 1), (0, 128)];
        assert_eq!(raster(&input, 8).unwrap(), [64, 0, 0, 0, 0, 0, 0, 128]);
        input.extend([(2, 0); 7]);
        assert_eq!(raster(&input, 8).unwrap(), [0, 0, 0, 0, 0, 0, 0, 1]);
    }
}
