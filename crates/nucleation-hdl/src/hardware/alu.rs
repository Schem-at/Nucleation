use super::{arithmetic, Hardware};
use crate::{components::Component, HdlError};

/// Wrapping arithmetic and logic with two operands `a`, `b` and output
/// `y`. The three scalar controls have independent meanings. `copy` masks
/// A, `sub` complements B and supplies the initial arithmetic carry, and
/// `logic` suppresses all carries. With all controls low this adds A and B.
/// Set only `sub` for subtraction, only `logic` for XOR, both for XNOR.
/// Setting `copy` and `logic` passes B through.
#[derive(Clone, Copy, Debug)]
pub struct Alu {
    width: usize,
}

impl Default for Alu {
    fn default() -> Self {
        Self::new()
    }
}
impl Alu {
    /// Start with eight-bit operands.
    pub fn new() -> Self {
        Self { width: 8 }
    }
    /// Set operand and result width.
    pub fn word_width(mut self, width: usize) -> Self {
        self.width = width;
        self
    }
    /// Build a reusable ALU with shared parity for each carry and result.
    pub fn build(self) -> Result<Hardware, HdlError> {
        let width = self.width;
        if width == 0 || width > 65536 {
            return Err(HdlError::Unsupported(
                "ALU width must be 1 through 65536".into(),
            ));
        }
        let mut c = Component::new("alu")?;
        let a = c.input("a", width)?;
        let b = c.input("b", width)?;
        let sub = c.input("sub", 1)?[0];
        let logic = c.input("logic", 1)?[0];
        let copy = c.input("copy", 1)?[0];
        let mut carry = c.lut("seed", [sub, logic], |[s, l]| s && !l)?;
        let mut out = Vec::with_capacity(width);
        for i in 0..width {
            let x = c.lut(&format!("x{i}"), [a[i], copy], |[v, m]| v && !m)?;
            let z = c.lut(&format!("z{i}"), [b[i], sub], |[v, s]| v ^ s)?;
            let parity = c.lut(&format!("parity{i}"), [x, z], |[x, z]| x ^ z)?;
            out.push(c.lut(&format!("result{i}"), [parity, carry], |[p, c]| p ^ c)?);
            if i + 1 < width {
                let g = c.lut(&format!("generate{i}"), [x, z, logic], |[x, z, l]| {
                    x && z && !l
                })?;
                carry = c.lut(&format!("carry{i}"), [g, parity, carry], |[g, p, c]| {
                    g || p && c
                })?;
            }
        }
        c.output("y", &out)?;
        Hardware::new(c, move || arithmetic::generate(width))
    }
}
