//! A folded ROM with a permanent decoder and one replaceable block per bit.
use super::{fold, tap, Component, ControlRom, Hardware, HdlError, GLASS, TORCH};
use crate::hardware::Point;

impl ControlRom {
    /// Generate a fixed-layout ROM with 1–8 address bits and 1–64 output bits.
    /// Words are in ascending address order, with omitted trailing words set
    /// to zero. Each word must fit in `width` bits. The first addresses occupy
    /// the lowest of up to `layers` planes (1–256), as in [Self::folded].
    ///
    /// Both ports face north. Input `addr[i]` is at `(-4*(i+1), -8, 0)` and
    /// output `q[i]` at `(4*i, 0, 0)`. Every address, including a zero word,
    /// has the same full set of taps. Only the blocks at [Self::image_patch]
    /// positions vary with the contents.
    ///
    /// ```
    /// use nucleation_hdl::ControlRom;
    /// let image = ControlRom::image(8, 16, &[0x1234, 0x5678], 8)?;
    /// let mut sim = image.simulator()?;
    /// sim.drive("addr", 1)?;
    /// assert_eq!(sim.read("q")?, 0x5678);
    /// # Ok::<(), nucleation_hdl::HdlError>(())
    /// ```
    pub fn image(
        address_bits: usize,
        width: usize,
        words: &[u64],
        layers: usize,
    ) -> Result<Hardware, HdlError> {
        let patch = Self::image_patch(address_bits, width, words, layers)?;
        let count = 1usize << address_bits;
        let pins: Vec<_> = (1..=address_bits as i32).map(|i| -4 * i).collect();
        // Reserve every crossing. No sparse-row elimination, wire trimming
        // based on the word values or cost-based permutation is allowed here.
        let rows: Vec<_> = (0..count)
            .map(|address| {
                let tests = (0..address_bits)
                    .map(|bit| Some(address & (1 << bit) != 0))
                    .collect();
                (tests, vec![true; width])
            })
            .collect();
        let circuit = logic(address_bits, width, words)?;
        Hardware::new(circuit, move || {
            let mut tile = fold::stack(&pins, width, &rows, layers)?;
            for &(point, state) in &patch {
                let Some(cell) = tile.build.cells.get_mut(&point).filter(|s| *s == TORCH) else {
                    return Err(HdlError::Layout(format!("missing ROM tap at {point:?}")));
                };
                if state == GLASS {
                    *cell = GLASS.into();
                }
            }
            Ok(tile)
        })
    }

    /// Encode every physical program bit of [Self::image] in tile-local coordinates.
    /// Entry `address * width + bit` holds the position and block state for
    /// that bit, least significant bit first, including trailing zero words.
    /// A redstone torch encodes one and insulating glass encodes zero.
    ///
    /// Keep the address width, word width and layer count fixed across edits.
    /// Apply the returned states to the authored build before settling it.
    /// When the tile is transformed, transform its patch positions the same way.
    /// Patching blocks alone leaves the original HDL definition unchanged.
    ///
    /// For an already loaded mc-tick world, pause the clock, call
    /// `Simulation::place_block` at each changed position and notify the
    /// neighbors of the conductor one block above it with
    /// `Simulation::notify_neighbors`. Allow the circuit to settle before
    /// sampling the output or advancing the clock.
    pub fn image_patch(
        address_bits: usize,
        width: usize,
        words: &[u64],
        layers: usize,
    ) -> Result<Vec<(Point, &'static str)>, HdlError> {
        if !(1..=8).contains(&address_bits)
            || !(1..=64).contains(&width)
            || !(1..=256).contains(&layers)
        {
            return Err(HdlError::Parse(
                "ROM image needs 1–8 address bits, 1–64 output bits and 1–256 layers".into(),
            ));
        }
        let count = 1usize << address_bits;
        if words.len() > count || (width < 64 && words.iter().any(|word| word >> width != 0)) {
            return Err(HdlError::Parse(format!(
                "ROM image exceeds {count} words of {width} bits"
            )));
        }
        let depth = count.div_ceil(layers);
        let mut patch = Vec::with_capacity(count * width);
        for address in 0..count {
            let word = words.get(address).copied().unwrap_or(0);
            let level = (address / depth) as i32 * fold::PITCH;
            for bit in 0..width {
                let (x, y, z) = tap(address % depth, bit);
                let state = if word & (1 << bit) != 0 { TORCH } else { GLASS };
                patch.push(((x, y + level, z + fold::FRONT), state));
            }
        }
        Ok(patch)
    }
}

// A balanced mux tree gives the HDL model the same address ordering
// without a serial chain of 256 gates. Only the leaf truth tables vary.
fn logic(bits: usize, width: usize, words: &[u64]) -> Result<Component, HdlError> {
    let mut c = Component::new("rom_image")?;
    let addr = c.input("addr", bits)?;
    let mut q = Vec::with_capacity(width);
    for bit in 0..width {
        let mut level = Vec::new();
        for base in (0..1usize << bits).step_by(2) {
            level.push(c.lut(&format!("pair_{bit}_{base}"), [addr[0]], |[sel]| {
                words.get(base + usize::from(sel)).copied().unwrap_or(0) & (1 << bit) != 0
            })?);
        }
        for (i, &pin) in addr.iter().enumerate().skip(1) {
            for j in 0..level.len() / 2 {
                level[j] = c.lut(
                    &format!("mux_{bit}_{i}_{j}"),
                    [pin, level[2 * j], level[2 * j + 1]],
                    |[sel, a, b]| if sel { b } else { a },
                )?;
            }
            level.truncate(level.len() / 2);
        }
        q.push(level[0]);
    }
    c.output("q", &q)?;
    Ok(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_images_without_truncation() {
        for (bits, width, layers) in [
            (0, 1, 1),
            (9, 1, 1),
            (1, 0, 1),
            (8, 65, 3),
            (8, 1, 0),
            (8, 1, 257),
        ] {
            assert!(ControlRom::image(bits, width, &[], layers).is_err());
        }
        assert!(ControlRom::image(1, 1, &[0, 0, 0], 1).is_err());
        assert!(ControlRom::image_patch(3, 63, &[1 << 63], 1).is_err());
        let patch = ControlRom::image_patch(1, 64, &[u64::MAX], 1).unwrap();
        assert_eq!(patch[63], ((252, -2, 12), TORCH));
        assert_eq!(patch[64], ((0, -2, 15), GLASS));
    }

    #[test]
    fn swapping_all_cells_preserves_the_decoder_and_contacts() {
        let mut blank = ControlRom::image(3, 5, &[], 3).unwrap().tile().unwrap();
        let full = ControlRom::image(3, 5, &[31; 8], 3)
            .unwrap()
            .tile()
            .unwrap();
        assert_eq!(blank.inputs, full.inputs);
        assert_eq!(blank.outputs, full.outputs);
        assert_eq!(blank.build.bounds(), full.build.bounds());
        let patch = ControlRom::image_patch(3, 5, &[31; 8], 3).unwrap();
        assert_eq!(patch.len(), 40);
        assert_eq!(patch[39], ((16, 22, 15), TORCH));
        for (point, state) in patch {
            assert_eq!(blank.build.cells[&point], GLASS);
            assert_eq!(full.build.cells[&point], TORCH);
            *blank.build.cells.get_mut(&point).unwrap() = state.into();
        }
        assert_eq!(blank.build.cells, full.build.cells);
    }

    #[cfg(feature = "mc-tick")]
    #[test]
    fn all_256_addresses_and_live_patch() {
        use crate::verify::simulate;
        const WIDTH: usize = 17;
        const LAYERS: usize = 6;
        let words: Vec<u64> = (0..256)
            .map(|i| match i {
                0 => 0,
                255 => (1 << WIDTH) - 1,
                _ => (i * 0x15b3d) & ((1 << WIDTH) - 1),
            })
            .collect();
        let hw = ControlRom::image(8, WIDTH, &words, LAYERS).unwrap();
        let mut model = hw.simulator().unwrap();
        let mut tile = ControlRom::image(8, WIDTH, &[], LAYERS)
            .unwrap()
            .tile()
            .unwrap();
        let patch = ControlRom::image_patch(8, WIDTH, &words, LAYERS).unwrap();
        for &((x, y, z), state) in &patch {
            tile.build.force(x, y, z, state);
        }
        assert_eq!(tile.build.cells, hw.tile().unwrap().build.cells);
        let mut s = simulate(&tile.build, 1000).unwrap();
        s.sim.discard_recording();
        for i in 0..256 {
            let address = (i * 73) & 255;
            let word = words[address];
            for (bit, &(x, y, z)) in tile.inputs["addr"].iter().enumerate() {
                assert_eq!((x, y, z), (-4 * (bit as i32 + 1), -8, 0));
                if s.powered(x, y, z).unwrap() != (address >> bit & 1 != 0) {
                    s.use_block(x, y, z);
                }
            }
            assert!(s.settle(1000));
            model.drive("addr", address as u64).unwrap();
            assert_eq!(model.read("q").unwrap(), word);
            for (bit, &(x, y, z)) in tile.outputs["q"].iter().enumerate() {
                assert_eq!((x, y, z), (4 * bit as i32, 0, 0));
                assert_eq!(
                    s.on(x, y, z),
                    word >> bit & 1 != 0,
                    "address {address}, bit {bit}"
                );
            }
        }
        // Replace one live crossing twice without moving the address levers.
        let address = (255 * 73) & 255;
        let bit = WIDTH - 1;
        let ((x, y, z), original) = patch[address * WIDTH + bit];
        let (a, b, c) = tile.build.bounds().0;
        let point = mc_tick::Pos::new(x - a, y - b, z - c);
        for state in [if original == GLASS { TORCH } else { GLASS }, original] {
            let id = s.sim.registry().get(state).unwrap();
            s.sim.place_block(point, id);
            // The changed torch powers the solid block above. Re-evaluate
            // the dust on that block when patching an already settled world.
            s.sim
                .notify_neighbors(mc_tick::Pos::new(x - a, y - b + 1, z - c));
            assert!(s.settle(1000));
            assert_eq!(s.on(4 * bit as i32, 0, 0), state == TORCH);
        }
    }
}
