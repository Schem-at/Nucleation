//! Full-width integer multiplication using carry-save compression.
use crate::{
    components::{Bit, Component},
    HdlError,
};

/// A combinational multiplier with equal-width inputs `a` and `b`.
/// The little-endian `product` bus is twice as wide as either operand.
/// Signed inputs and results use two's complement.
///
/// ```
/// use nucleation_hdl::Multiplier;
/// let mul = Multiplier::new().word_width(8).signed(true).build()?;
/// let mut sim = mul.simulator()?;
/// sim.drive("a", 0x80)?; // -128
/// sim.drive("b", 3)?;
/// assert_eq!(sim.read("product")?, 0xfe80); // -384
/// # Ok::<(), nucleation_hdl::HdlError>(())
/// ```
#[derive(Clone, Copy, Debug)]
pub struct Multiplier {
    width: usize,
    signed: bool,
}

impl Default for Multiplier {
    fn default() -> Self {
        Self::new()
    }
}

impl Multiplier {
    /// Start with unsigned eight-bit operands.
    pub fn new() -> Self {
        Self {
            width: 8,
            signed: false,
        }
    }

    /// Set the width of both inputs, from 1 to 256 bits.
    pub fn word_width(mut self, width: usize) -> Self {
        self.width = width;
        self
    }

    /// Interpret both operands as signed two's complement values.
    pub fn signed(mut self, signed: bool) -> Self {
        self.signed = signed;
        self
    }

    /// Elaborate into ordinary LUTs, ready for instantiation or routing.
    pub fn build(self) -> Result<Component, HdlError> {
        let n = self.width;
        // Bound the quadratic partial product array before allocating.
        if !(1..=256).contains(&n) {
            return Err(HdlError::Unsupported(
                "multiplier width must be 1 through 256".into(),
            ));
        }
        let mut c = Component::new("multiplier")?;
        let a = c.input("a", n)?;
        let b = c.input("b", n)?;
        let mut cols = vec![Vec::new(); 2 * n - 1];
        for (i, &x) in a.iter().enumerate() {
            for (j, &y) in b.iter().enumerate() {
                let negative = self.signed && ((i == n - 1) ^ (j == n - 1));
                cols[i + j]
                    .push(c.lut(&format!("pp{i}_{j}"), [x, y], |[x, y]| (x && y) ^ negative)?);
            }
        }
        let mut product = vec![cols[0][0]];
        if n == 1 {
            // Even in signed mode (-1)*(-1) = +1.
            product.push(c.lut("high", [], |[]| false)?);
        } else {
            // Baugh-Wooley. Complementing the negative partial products
            // introduces 2^(2n-1) - 2^n. Add 2^n here and toggle the
            // final carry (weight 2^(2n-1)) after the prefix adder.
            if self.signed {
                cols[n].push(c.lut("bias", [], |[]| true)?);
            }
            // Dadda limits, traversed from the tallest stage down to
            // two rows. Carries are inputs to the next stage only.
            let mut limits = Vec::new();
            let mut limit = 2;
            while limit < n {
                limits.push(limit);
                limit = limit * 3 / 2;
            }
            for limit in limits.into_iter().rev() {
                cols = compress(&mut c, cols, limit)?;
            }
            finish(&mut c, &cols, &mut product, self.signed)?;
        }
        c.output("product", &product)?;
        Ok(c)
    }
}

fn compress(
    c: &mut Component,
    cols: Vec<Vec<Bit>>,
    limit: usize,
) -> Result<Vec<Vec<Bit>>, HdlError> {
    let mut out = vec![Vec::new(); cols.len()];
    for (i, mut inputs) in cols.into_iter().enumerate() {
        while inputs.len() + out[i].len() > limit {
            let full = inputs.len() + out[i].len() > limit + 1;
            let id = format!("{limit}_{i}_{}", out[i].len());
            let x = inputs.pop().unwrap();
            let y = inputs.pop().unwrap();
            let p = c.lut(&format!("p{id}"), [x, y], |[x, y]| x ^ y)?;
            let (sum, carry) = if full {
                // Reuse parity to implement majority with a single
                // selector. Equal inputs decide the carry themselves.
                let z = inputs.pop().unwrap();
                (
                    c.lut(&format!("s{id}"), [p, z], |[p, z]| p ^ z)?,
                    select(c, &format!("c{id}"), p, x, z)?,
                )
            } else {
                (p, c.lut(&format!("c{id}"), [x, y], |[x, y]| x && y)?)
            };
            out[i].push(sum);
            out[i + 1].push(carry);
        }
        out[i].extend(inputs);
    }
    Ok(out)
}

fn select(
    c: &mut Component,
    name: &str,
    p: Bit,
    local: Bit,
    incoming: Bit,
) -> Result<Bit, HdlError> {
    c.lut(
        name,
        [p, local, incoming],
        |[p, x, y]| if p { y } else { x },
    )
}

// A carry decision forwards the incoming bit when propagate is high.
// Otherwise its local value wins. The local bit is immaterial during
// propagation, so the physical selector can take one operand directly.
#[derive(Clone, Copy)]
struct Decision {
    propagate: Bit,
    local: Bit,
}

fn finish(
    c: &mut Component,
    cols: &[Vec<Bit>],
    product: &mut Vec<Bit>,
    signed: bool,
) -> Result<(), HdlError> {
    // Weight one is always the two cross products. Weight zero
    // is a single bit, so there is no incoming carry.
    let pair = [cols[1][0], cols[1][1]];
    product.push(c.lut("prop1", pair, |[x, y]| x ^ y)?);
    let seed = c.lut("seed", pair, |[x, y]| x && y)?;
    let mut decisions = Vec::new();
    for (i, col) in cols.iter().enumerate().skip(2) {
        let x = col[0];
        let (propagate, local) = if let Some(&y) = col.get(1) {
            debug_assert_eq!(col.len(), 2);
            (c.lut(&format!("prop{i}"), [x, y], |[x, y]| x ^ y)?, x)
        } else {
            // The unsigned top column can contain a single bit.
            (x, c.lut(&format!("zero{i}"), [], |[]| false)?)
        };
        decisions.push(Decision { propagate, local });
    }
    let carries = prefix(c, seed, &decisions, 0)?;
    for (i, (op, &carry)) in decisions.iter().zip(&carries).enumerate() {
        product.push(c.lut(
            &format!("result{}", i + 2),
            [op.propagate, carry],
            |[p, v]| p ^ v,
        )?);
    }
    let top = carries[decisions.len()];
    product.push(if signed {
        c.lut("sign", [top], |[v]| !v)?
    } else {
        top
    });
    Ok(())
}

// Brent-Kung prefix scan. Combine adjacent decisions in parallel,
// recurse on the odd positions, then fill in the missing even carries.
// The output includes the incoming seed and the final carry.
fn prefix(
    c: &mut Component,
    seed: Bit,
    ops: &[Decision],
    level: usize,
) -> Result<Vec<Bit>, HdlError> {
    let Some((first, rest)) = ops.split_first() else {
        return Ok(vec![seed]);
    };
    let head = select(
        c,
        &format!("head{level}"),
        first.propagate,
        first.local,
        seed,
    )?;
    let mut pairs = Vec::new();
    for (i, pair) in rest.chunks_exact(2).enumerate() {
        let (lo, hi) = (pair[0], pair[1]);
        pairs.push(Decision {
            propagate: c.lut(
                &format!("prop{level}_{i}"),
                [lo.propagate, hi.propagate],
                |[a, b]| a && b,
            )?,
            local: select(
                c,
                &format!("local{level}_{i}"),
                hi.propagate,
                hi.local,
                lo.local,
            )?,
        });
    }
    let mut out = vec![seed];
    for (i, carry) in prefix(c, head, &pairs, level + 1)?.into_iter().enumerate() {
        out.push(carry);
        if let Some(op) = rest.get(2 * i) {
            out.push(select(
                c,
                &format!("fill{level}_{i}"),
                op.propagate,
                op.local,
                carry,
            )?);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_small_and_byte_pair() {
        for signed in [false, true] {
            for width in 1..=8 {
                let c = Multiplier::new()
                    .word_width(width)
                    .signed(signed)
                    .build()
                    .unwrap();
                assert!(!c.is_sequential());
                let mut sim = c.simulator().unwrap();
                let base = 1u64 << width;
                let operand = |v: u64| {
                    if signed && v >= base / 2 {
                        v as i64 - base as i64
                    } else {
                        v as i64
                    }
                };
                for a in 0..base {
                    sim.drive("a", a).unwrap();
                    for b in 0..base {
                        sim.drive("b", b).unwrap();
                        let expected = (operand(a) * operand(b)) as u64 & (base * base - 1);
                        assert_eq!(
                            sim.read("product").unwrap(),
                            expected,
                            "{width}-bit {a} * {b}, signed={signed}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn wide_products_and_width_limits() {
        for width in [0, 257, usize::MAX] {
            assert!(Multiplier::new().word_width(width).build().is_err());
        }
        for width in [9, 16, 31, 32] {
            let max = (1u64 << width) - 1;
            let cases = [
                (max, max),
                (max - 1, max / 2),
                (max / 2 + 1, max / 2 + 1),
                (0xaaaa_aaaa & max, 0x5555_5555 & max),
            ];
            let c = Multiplier::default().word_width(width).build().unwrap();
            let mut sim = c.simulator().unwrap();
            for (a, b) in cases {
                sim.drive("a", a).unwrap();
                sim.drive("b", b).unwrap();
                assert_eq!(sim.read("product").unwrap(), a * b);
            }
        }
    }
}

#[cfg(all(test, feature = "mc-tick"))]
mod physical {
    use super::*;
    use crate::{
        plan_blif,
        verify::{simulate, Sim},
        PortLayout,
    };
    use std::time::Instant;

    struct Panel {
        sim: Sim,
        levers: Vec<(i32, i32, i32)>,
        lamps: Vec<(i32, i32)>,
        previous: u16,
        delay: u32,
    }

    impl Panel {
        fn new(signed: bool) -> Self {
            let c = Multiplier::new().signed(signed).build().unwrap();
            // The two operands sit between the high and low product bytes.
            let mut pins = PortLayout::new();
            for i in 0..8 {
                pins.insert(format!("a[{i}]"), (2, i));
                pins.insert(format!("b[{i}]"), (1, i));
                pins.insert(format!("product[{i}]"), (3, i));
                pins.insert(format!("product[{}]", i + 8), (0, i));
            }
            let start = Instant::now();
            let (chip, r) =
                plan_blif(&c.blif().unwrap(), "mul", &pins, &Default::default()).unwrap();
            let plan = &r.candidates[r.selected];
            println!("Signed={signed} routed in {:?}, {plan:?}", start.elapsed());
            let mut sim = simulate(&chip.build, 4000).unwrap();
            sim.sim.discard_recording();
            let lamps = chip
                .outputs
                .iter()
                .map(|(name, _)| {
                    let (_, y, z) = chip.probes[&chip.comp.vid(name, 1)];
                    (y, z)
                })
                .collect();
            let levers = chip.levers.into_iter().map(|(_, p)| p).collect();
            Self {
                sim,
                levers,
                lamps,
                previous: 0,
                delay: plan.delay_gt,
            }
        }
        fn drive(&mut self, inputs: u16) {
            for (i, &(x, y, z)) in self.levers.iter().enumerate() {
                if (inputs ^ self.previous) & (1 << i) != 0 {
                    self.sim.use_block(x, y, z);
                }
            }
            self.previous = inputs;
        }
        fn read(&self) -> u16 {
            self.lamps
                .iter()
                .enumerate()
                .fold(0u16, |word, (i, &(y, z))| match self.sim.block(0, y, z) {
                    "minecraft:redstone_lamp[lit=true]" => word | (1 << i),
                    "minecraft:redstone_lamp[lit=false]" => word,
                    other => panic!("missing lamp {i}, found {other}"),
                })
        }
    }

    #[test]
    fn signed_byte_lamps() {
        let mut panel = Panel::new(true);
        let cases: [i8; 15] = [
            -128, -127, -77, -33, -16, -1, 0, 1, 2, 3, 15, 63, 85, 126, 127,
        ];
        let mut worst = 0;
        let start = Instant::now();
        for a in cases {
            for b in cases {
                panel.drive(u16::from_le_bytes([a as u8, b as u8]));
                let mut value = panel.read();
                // Allow for the output repeater and lamp turn-off delay
                // beyond the timing report's final dust probe.
                for tick in 1..=panel.delay + 8 {
                    panel.sim.run_gt(1);
                    let next = panel.read();
                    if next != value {
                        value = next;
                        worst = worst.max(tick);
                    }
                }
                assert_eq!(value as i16, i16::from(a) * i16::from(b), "{a} * {b}");
            }
        }
        println!(
            "{} pairs in {:?}, latest lamp change {worst} GT",
            cases.len().pow(2),
            start.elapsed()
        );
    }

    #[test]
    #[ignore = "exhaustive physical sweep of both 8x8 multipliers, run in release mode"]
    fn every_byte_pair_on_lamps() {
        for signed in [true, false] {
            let mut panel = Panel::new(signed);
            let start = Instant::now();
            let initial = panel.sim.sim.tick_count();
            let mut worst = 0;
            // Gray order changes exactly one lever between consecutive
            // pairs and visits every assignment without resetting the build.
            for i in 0..=u16::MAX {
                let inputs = i ^ (i >> 1);
                let [a, b] = inputs.to_le_bytes();
                let expected = if signed {
                    (i16::from(a as i8) * i16::from(b as i8)) as u16
                } else {
                    u16::from(a) * u16::from(b)
                };
                panel.drive(inputs);
                let before = panel.sim.sim.tick_count();
                assert!(panel.sim.settle(400), "failed to settle {a} * {b}");
                worst = worst.max(panel.sim.sim.tick_count() - before);
                assert_eq!(panel.read(), expected, "{a} * {b}, signed={signed}");
            }
            let ticks = panel.sim.sim.tick_count() - initial;
            println!(
                "65,536 pairs in {:?}, {ticks} GT, worst settle {worst} GT",
                start.elapsed()
            );
        }
    }
}
