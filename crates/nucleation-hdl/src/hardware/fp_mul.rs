//! Combinational binary32 multiplication. Round once to nearest, ties to even.
//! Gradual underflow, signed zeros, canonical positive quiet NaN.
use super::{Hardware, Mul24, Tile};
use crate::{
    components::{Bit, Component},
    HdlError,
};

/// Binary32 A and B to binary32 Y, with no clock or opcode.
#[derive(Debug, Default, Clone, Copy)]
pub struct Fp32Mul;
impl Fp32Mul {
    /// Construct a binary32 multiplier.
    pub fn new() -> Self {
        Self
    }
    /// Structural logic and physical placement with identical interfaces.
    pub fn build(self) -> Result<Hardware, HdlError> {
        let mut c = Component::new("fmul")?;
        let a = c.input("a", 32)?;
        let b = c.input("b", 32)?;
        let mut prep = |x: &[Bit], name: &str| -> Result<_, HdlError> {
            let mut sig = x[..23].to_vec();
            let mut meta = x[23..].to_vec();
            let mut any = |bits: &[Bit], label: &str| -> Result<Bit, HdlError> {
                let mut t = bits[0];
                for (i, &v) in bits.iter().enumerate().skip(1) {
                    t = c.lut(&format!("{name}_{label}_{i}"), [t, v], |[u, v]| u || v)?;
                }
                Ok(t)
            };
            sig.push(any(&x[23..31], "hidden")?);
            meta.push(any(&x[..23], "nonzero")?);
            Ok((sig, meta))
        };
        let (sa, ma) = prep(&a, "a")?;
        let (sb, mb) = prep(&b, "b")?;
        let product = c.instance(
            "significands",
            &*Mul24::new().build()?,
            [("a", &sa), ("b", &sb)],
        )?;
        let post = c.instance(
            "pack",
            &suffix()?,
            [("p", product.output("product")?), ("ma", &ma), ("mb", &mb)],
        )?;
        c.output("y", post.output("y")?)?;
        Hardware::new(c, generate)
    }
}

struct Logic {
    c: Component,
    id: usize,
    z: Bit,
}
impl Logic {
    fn gate<const N: usize>(&mut self, bits: [Bit; N], f: impl Fn([bool; N]) -> bool) -> Bit {
        self.id += 1;
        self.c
            .lut(&format!("g{}", self.id), bits, f)
            .expect("local LUT")
    }
    fn not(&mut self, x: Bit) -> Bit {
        self.gate([x], |[x]| !x)
    }
    fn or(&mut self, a: Bit, b: Bit) -> Bit {
        self.gate([a, b], |[x, y]| x || y)
    }
    fn and(&mut self, a: Bit, b: Bit) -> Bit {
        self.gate([a, b], |[x, y]| x && y)
    }
    fn mux(&mut self, s: Bit, a: Bit, b: Bit) -> Bit {
        if a == b {
            return a;
        }
        self.gate([s, a, b], |[s, x, y]| if s { x } else { y })
    }
    fn reduce(&mut self, b: &[Bit], all: bool) -> Bit {
        if b.len() == 1 {
            return b[0];
        }
        let half = b.len() / 2;
        let lo = self.reduce(&b[..half], all);
        let hi = self.reduce(&b[half..], all);
        if all {
            self.and(lo, hi)
        } else {
            self.or(lo, hi)
        }
    }
    fn add(&mut self, a: &[Bit], b: &[Bit], mut carry: Bit) -> Vec<Bit> {
        let mut out = vec![];
        for (&x, &y) in a.iter().zip(b) {
            out.push(self.gate([x, y, carry], |[x, y, z]| x ^ y ^ z));
            carry = self.gate([x, y, carry], |[x, y, z]| (x && y) || ((x ^ y) && z));
        }
        out
    }
    fn increment(&mut self, a: &[Bit], mut carry: Bit) -> (Vec<Bit>, Bit) {
        let mut out = vec![];
        // A group propagates the incoming one iff every bit is set.
        // Compute that path in parallel with the local sum bits.
        for group in a.chunks(5) {
            let mut local = carry;
            for (i, &x) in group.iter().enumerate() {
                out.push(self.gate([x, local], |[x, c]| x ^ c));
                if i + 1 < group.len() {
                    local = self.and(x, local);
                }
            }
            let propagate = self.reduce(group, true);
            carry = self.and(carry, propagate);
        }
        (out, carry)
    }
    // Position of the highest set bit in a power-of-two tree.
    fn priority(&mut self, p: &[Bit]) -> (Bit, Vec<Bit>) {
        if p.len() == 1 {
            return (p[0], vec![]);
        }
        let (a, l) = self.priority(&p[..p.len() / 2]);
        let (b, h) = self.priority(&p[p.len() / 2..]);
        let mut pos = l
            .into_iter()
            .zip(h)
            .map(|(x, y)| self.mux(b, y, x))
            .collect::<Vec<_>>();
        pos.push(b);
        (self.or(a, b), pos)
    }
    fn meta(&mut self, m: &[Bit]) -> (Vec<Bit>, Bit, Bit) {
        let max = self.reduce(&m[..8], true);
        let any = self.reduce(&m[..8], false);
        let mut e = m[..8].to_vec();
        e[0] = self.gate([any, e[0]], |[any, x]| !any || x);
        e.resize(10, self.z);
        (e, max, self.and(max, m[9]))
    }
}

// Independent structural reference for the physical exponent, normalization,
// rounding and classification circuits.
fn suffix() -> Result<Component, HdlError> {
    let mut c = Component::new("pack32")?;
    let p = c.input("p", 48)?;
    let ma = c.input("ma", 10)?;
    let mb = c.input("mb", 10)?;
    let z = c.lut("zero", [], |[]| false)?;
    let one = c.lut("one", [], |[]| true)?;
    let mut g = Logic { c, id: 0, z };
    let (base, ia, na, ib, nb, sa, sb) = {
        let (ea, ia, na) = g.meta(&ma);
        let (eb, ib, nb) = g.meta(&mb);
        let sum = g.add(&ea, &eb, z);
        let bias = (0..10)
            .map(|i| if (-152i32) & (1 << i) != 0 { one } else { z })
            .collect::<Vec<_>>();
        (g.add(&sum, &bias, z), ia, na, ib, nb, ma[8], mb[8])
    };
    // Value = product * 2^(effective_a + effective_b - 300).
    // If neither operand has a hidden bit the result always rounds to
    // zero. Otherwise a nonzero product has at least bit 23 set or higher.
    let (live, mut pos) = {
        let mut top = p[23..].to_vec();
        top.resize(32, z);
        g.priority(&top)
    };
    pos.resize(10, z);
    // Subtract one extra unit so the subnormal shift distance is a
    // ones-complement operation. Feed that unit into the position adder.

    let (normal, sub) = {
        let em1 = g.add(&base, &pos, one);
        (g.increment(&em1, one).0, em1[9])
    };
    let distance = base.iter().map(|&v| g.not(v)).collect::<Vec<_>>();
    let far = g.reduce(&distance[6..], false);
    let tiny = g.and(sub, far);
    // Shift by max(position,151-sum). Index zero is the guard bit.
    // OR every discarded group into sticky before its data disappears.
    let selects = (0..6)
        .map(|i| g.mux(sub, distance[i], pos[i]))
        .collect::<Vec<_>>();
    let (data, dropped) = {
        let mut data = vec![z];
        data.extend(&p);
        let mut dropped = vec![z; 6];
        for i in (0..6).rev() {
            let step = 1 << i;
            dropped[i] = g.reduce(&data[..step], false);
            // Lower stages can move at most step - 1 more positions.
            data = (0..data.len().min(24 + step - 1))
                .map(|j| {
                    g.mux(
                        selects[i],
                        data.get(j + step).copied().unwrap_or(z),
                        data[j],
                    )
                })
                .collect();
        }
        (data, dropped)
    };
    let lost = selects
        .iter()
        .zip(dropped)
        .map(|(&s, b)| g.and(s, b))
        .collect::<Vec<_>>();
    let sticky = g.reduce(&lost, false);
    let round = g.gate([data[0], sticky, data[1]], |[guard, sticky, odd]| {
        guard && (sticky || odd)
    });
    // Mask and pack first. A carry from fraction bit 22 increments the
    // exponent directly. This also promotes a rounded subnormal and turns
    // the largest finite value into infinity without a second adder.

    let e = normal[..9]
        .iter()
        .map(|&v| g.mux(sub, z, v))
        .collect::<Vec<_>>();
    let max = g.reduce(&e[..8], true);
    let overflow = g.or(max, e[8]);
    let special = g.or(ia, ib);
    let invalid = g.gate([special, live], |[inf, live]| inf && !live);
    let nan = g.gate([invalid, na, nb], |[invalid, a, b]| invalid || a || b);
    let finite = g.gate([live, tiny, special], |[l, t, s]| l && !t && !s);
    let saturate = g.gate([live, overflow, special], |[l, o, s]| s || (l && o));
    let keep = g.gate([finite, overflow], |[f, o]| f && !o);
    let inc = g.and(round, keep);
    let sign = g.gate([sa, sb, nan], |[a, b, n]| (a ^ b) && !n);
    {
        let mut header = vec![];
        for &v in &e[..8] {
            header.push(g.gate([v, keep, saturate], |[v, k, s]| (v && k) || s));
        }
        let mut word = data[1..24]
            .iter()
            .map(|&v| g.and(v, keep))
            .collect::<Vec<_>>();
        word.extend(header);
        let (mut y, _) = g.increment(&word, inc);
        y[22] = g.or(y[22], nan);
        y.push(sign);
        g.c.output("y", &y)?;
    }
    Ok(g.c)
}
#[path = "fp_wires.rs"]
mod wires;
fn generate() -> Result<Tile, HdlError> {
    wires::attach(Mul24::new().build()?.tile()?)
}
