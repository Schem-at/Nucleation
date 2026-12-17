//! Combinational next-count logic for a clocked register.
use super::{ControlRom, HdlError};

impl ControlRom {
    /// Build a wrapping incrementer for a 1–21 bit counter.
    /// Feed the current value to the low `width` bits of `addr` and the
    /// hold signal to bit `width`. With hold low, `q` is the next value.
    /// With hold high it is the current value. Storage and redirection
    /// belong to the caller, so a ROM can read the same address in parallel.
    ///
    /// The product array uses `width * (width + 3) / 2` rows. A 21-bit
    /// incrementer fits in the 256-row limit with four rows to spare.
    ///
    /// ```
    /// use nucleation_hdl::ControlRom;
    /// let pc = ControlRom::incrementer(8)?.folded(3, &[0,1,2,3,4,5,6,7,8], 0)?;
    /// let mut sim = pc.simulator()?;
    /// sim.drive("addr", 255)?;
    /// assert_eq!(sim.read("q")?, 0);
    /// sim.drive("addr", 255 | (1 << 8))?;
    /// assert_eq!(sim.read("q")?, 255);
    /// # Ok::<(), nucleation_hdl::HdlError>(())
    /// ```
    pub fn incrementer(width: usize) -> Result<Self, HdlError> {
        if !(1..=21).contains(&width) {
            return Err(HdlError::Unsupported(
                "incrementer needs 1..=21 data bits".into(),
            ));
        }
        let mut terms = Vec::new();
        for i in 0..width {
            let mut output = vec![false; width];
            output[i] = true;
            let mut carry = vec![None; width + 1];
            let mut hold = carry.clone();
            hold[width] = Some(true);
            hold[i] = Some(true);
            terms.push((hold, output.clone()));
            // The first zero among the lower bits stops the carry.
            // Each row examines its whole prefix in parallel.
            carry[width] = Some(false);
            for j in 0..i {
                let mut keep = carry.clone();
                keep[j] = Some(false);
                keep[i] = Some(true);
                terms.push((keep, output.clone()));
                carry[j] = Some(true);
            }
            carry[i] = Some(false);
            terms.push((carry, output));
        }
        Self::patterns(width + 1, terms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths_wrap_and_hold() -> Result<(), HdlError> {
        for width in [0, 22, usize::MAX] {
            assert!(ControlRom::incrementer(width).is_err());
        }
        for width in 1..=21 {
            let inc = ControlRom::incrementer(width)?;
            let mut model = inc.simulator()?;
            let hold = 1u64 << width;
            let mask = hold - 1;
            for i in 0..=width {
                let v = (1u64 << i) - 1;
                model.drive("addr", v)?;
                assert_eq!(model.read("q")?, (v + 1) & mask);
                model.drive("addr", v | hold)?;
                assert_eq!(model.read("q")?, v);
            }
        }
        Ok(())
    }

    #[cfg(feature = "mc-tick")]
    #[test]
    fn all_byte_transitions_in_folded_array() -> Result<(), String> {
        let tile = ControlRom::incrementer(8)
            .and_then(|rom| rom.folded(3, &[0, 1, 2, 3, 4, 5, 6, 7, 8], 0))
            .and_then(|hw| hw.tile())
            .map_err(|e| e.to_string())?;
        let mut s = crate::verify::simulate(&tile.build, 500)?;
        s.sim.discard_recording();
        for i in 0..512u32 {
            let input = (i * 211) % 512;
            for (bit, &(x, y, z)) in tile.inputs["addr"].iter().enumerate() {
                if s.powered(x, y, z) != Some(input >> bit & 1 != 0) {
                    s.use_block(x, y, z)
                }
            }
            assert!(s.settle(500));
            let want = (input as u8).wrapping_add(u8::from(input < 256));
            for (bit, &(x, y, z)) in tile.outputs["q"].iter().enumerate() {
                assert_eq!(
                    s.on(x, y, z),
                    want >> bit & 1 != 0,
                    "input {input} bit {bit}"
                );
            }
        }
        Ok(())
    }
}
