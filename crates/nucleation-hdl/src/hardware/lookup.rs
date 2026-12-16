//! Byte-wide combinational functions with a local programmable logic array.
use super::{Hardware, Point, Tile};
use crate::{
    components::{Bit, Component},
    pla::{repeater, DUST},
    HdlError,
};
use std::collections::BTreeMap;

/// A fixed byte-to-byte function with little-endian ports `data` and `q`.
///
/// Input levers are on the west face at `(0, 2*i, 0)`. The output dust
/// contacts are on the east face at `(max_x, 2*i, 0)`. Both words have
/// bit zero at the bottom. Width and propagation time depend on the table.
/// Wait for the combinational result to settle before sampling it.
///
/// ```
/// use nucleation_hdl::hardware::Lookup;
/// let reverse = Lookup::new(u8::reverse_bits).build()?;
/// let mut sim = reverse.simulator()?;
/// sim.drive("data", 0x12)?;
/// assert_eq!(sim.read("q")?, 0x48);
/// # Ok::<(), nucleation_hdl::HdlError>(())
/// ```
#[derive(Clone, Debug)]
pub struct Lookup([u8; 256]);

impl Lookup {
    /// Evaluate the function once per address, in ascending order.
    pub fn new(mut f: impl FnMut(u8) -> u8) -> Self {
        Self(std::array::from_fn(|i| f(i as u8)))
    }

    /// Build an HDL component and a matching procedural tile. The HDL
    /// shares equivalent subfunctions between bits and addresses. The
    /// tile shares address comparisons between all matching output bits.
    pub fn build(self) -> Result<Hardware, HdlError> {
        let mut c = Component::new("lookup")?;
        let x = c.input("data", 8)?;
        let mut q = Vec::new();
        let mut cache = BTreeMap::new();
        for i in 0..8 {
            let bit = self.0.map(|word| word & (1 << i) != 0);
            q.push(select(&mut c, &x, &bit, &mut cache)?);
        }
        c.output("q", &q)?;
        Hardware::new(c, move || Array::build(&terms(self.0)))
    }
}

// Every recursion consumes the highest remaining input. A truth table's
// length therefore uniquely determines which input bits its entries use.
fn select(
    c: &mut Component,
    x: &[Bit],
    values: &[bool],
    cache: &mut BTreeMap<Vec<bool>, Bit>,
) -> Result<Bit, HdlError> {
    if let Some(&bit) = cache.get(values) {
        return Ok(bit);
    }
    let bit = if x.len() == 3 {
        c.lut(
            &format!("row{}", cache.len()),
            [x[0], x[1], x[2]],
            |[a, b, d]| values[usize::from(a) + 2 * usize::from(b) + 4 * usize::from(d)],
        )?
    } else {
        let (&s, rest) = x.split_last().unwrap();
        let (lo, hi) = values.split_at(values.len() / 2);
        let a = select(c, rest, lo, cache)?;
        let b = select(c, rest, hi, cache)?;
        if a == b {
            a
        } else {
            c.lut(&format!("mux{}", cache.len()), [s, a, b], |[s, a, b]| {
                if s {
                    b
                } else {
                    a
                }
            })?
        }
    };
    cache.insert(values.to_vec(), bit);
    Ok(bit)
}

#[derive(Clone, Copy)]
struct Term {
    mask: u8,
    value: u8,
    out: u8,
}

impl Term {
    // Enumerate all subsets of the don't-care bits, including zero.
    fn addresses(self) -> impl Iterator<Item = usize> {
        let free = !self.mask;
        std::iter::successors(Some(free), move |n| n.checked_sub(1).map(|v| v & free))
            .map(move |n| usize::from(n | self.value))
    }
}

fn terms(table: [u8; 256]) -> Vec<Term> {
    // Each of the 3^8 patterns is a masked equality. A pattern can drive
    // every bit set at *all* matching addresses, including overlapping ones.
    let mut choices = Vec::new();
    for mask in 0..=u8::MAX {
        let mut common = [u8::MAX; 256];
        for (i, &word) in table.iter().enumerate() {
            common[i & usize::from(mask)] &= word;
        }
        for (i, &out) in common.iter().enumerate() {
            let value = i as u8;
            if value & !mask == 0 && out != 0 {
                choices.push(Term { mask, value, out });
            }
        }
    }
    // Greedily remove the most outstanding (address, bit) pairs. A
    // singleton address is always available for any remaining one.
    let mut remaining = table;
    let mut result = Vec::new();
    while remaining.iter().any(|&v| v != 0) {
        let pick = *choices
            .iter()
            .max_by_key(|t| {
                let gain: u32 = t
                    .addresses()
                    .map(|a| (remaining[a] & t.out).count_ones())
                    .sum();
                (gain, t.mask.count_zeros())
            })
            .unwrap();
        for a in pick.addresses() {
            remaining[a] &= !pick.out;
        }
        result.push(pick);
    }
    // Later choices may have covered an earlier tap or a whole column.
    remaining = table;
    result.reverse();
    result.retain_mut(|t| {
        t.out &= t.addresses().fold(0, |v, a| v | remaining[a]);
        for a in t.addresses() {
            remaining[a] &= !t.out;
        }
        t.out != 0
    });
    result
}

const GLASS: &str = "minecraft:glass";
const SOLID: &str = "minecraft:yellow_concrete";
struct Array(Tile);

impl Array {
    fn put(&mut self, p: Point, state: &str) -> Result<(), HdlError> {
        if let Some(prev) = self.0.build.cells.insert(p, state.into()) {
            return Err(HdlError::Layout(format!(
                "lookup collision at {p:?}: {prev} / {state}"
            )));
        }
        Ok(())
    }
    fn on_glass(&mut self, (x, y, z): Point, state: &str) -> Result<(), HdlError> {
        self.put((x, y - 1, z), GLASS)?;
        self.put((x, y, z), state)
    }
    fn on(&mut self, (x, y, z): Point, state: &str) -> Result<(), HdlError> {
        self.put((x, y - 1, z), SOLID)?;
        self.put((x, y, z), state)
    }

    // Pairs of product terms share the same X coordinate. Inputs fan out
    // from Z=0 to either side. Outputs return on the outer two boundaries.
    // Odd X carries taps, leaving even X free for aligned repeaters.
    fn build(terms: &[Term]) -> Result<Tile, HdlError> {
        let mut a = Array(Tile::default());
        let last = 2 * terms.len().div_ceil(2) as i32 + 1;
        let east = repeater("west");
        for i in 0..8 {
            let y = 2 * i;
            a.put(
                (0, y, 0),
                "minecraft:lever[face=wall,facing=west,powered=false]",
            )?;
            a.put((1, y, 0), SOLID)?;
            a.0.inputs.entry("data".into()).or_default().push((0, y, 0));
            let rail = |x| {
                if (x - 2) % 16 == 0 {
                    east.as_str()
                } else {
                    DUST
                }
            };
            for x in 2..=last {
                a.on((x, y, 0), rail(x))?;
            }
            let mut connected = false;
            for (side, sign) in [(0, 1), (1, -1)] {
                let Some(first) = terms
                    .iter()
                    .skip(side)
                    .step_by(2)
                    .position(|t| t.out & (1 << i) != 0)
                else {
                    continue;
                };
                connected = true;
                for x in 3 + 2 * first as i32..=last {
                    a.on((x, y, 28 * sign), rail(x))?;
                }
                a.on((last + 1, y, 28 * sign), &east)?;
                let turn = repeater(if sign > 0 { "south" } else { "north" });
                for z in 1..=28 {
                    a.on((last + 2, y, z * sign), if z == 14 { &turn } else { DUST })?;
                }
            }
            if connected {
                a.on((last + 2, y, 0), DUST)?;
            }
            a.on((last + 3, y, 0), &east)?;
            a.on((last + 4, y, 0), DUST)?;
            a.0.outputs
                .entry("q".into())
                .or_default()
                .push((last + 4, y, 0));
        }
        for (j, &t) in terms.iter().enumerate() {
            a.column(3 + 2 * (j / 2) as i32, if j % 2 == 0 { 1 } else { -1 }, t)?;
        }
        Ok(a.0)
    }

    fn column(&mut self, x: i32, s: i32, t: Term) -> Result<(), HdlError> {
        let diode = repeater(if s > 0 { "north" } else { "south" });
        let torch = if s > 0 {
            "minecraft:redstone_wall_torch[facing=south,lit=true]"
        } else {
            "minecraft:redstone_wall_torch[facing=north,lit=true]"
        };
        // A cared-for literal drives the stair on mismatch. A torch
        // tests for a missing one, a diode for an unexpected one. The
        // lowest bit enters through a block at the foot of the glass
        // stair so the last of its 15 dust cells still receives power.
        for i in t.mask.trailing_zeros() as i32..8 {
            let y = 2 * i;
            if t.mask & (1 << i) != 0 {
                self.on((x, y, s), &diode)?;
                self.put((x, y, s * 2), SOLID)?;
                if t.value & (1 << i) != 0 {
                    self.put((x, y, s * 3), torch)?;
                } else {
                    self.on((x, y, s * 3), &diode)?;
                }
            }
            if i == 0 {
                self.on((x, y, s * 4), &diode)?;
                self.put((x, y, s * 5), SOLID)?;
                self.put((x, y + 1, s * 5), DUST)?;
            } else {
                self.on_glass((x, y, s * 4), DUST)?;
                self.on_glass((x, y + 1, s * 5), DUST)?;
            }
        }
        // A match lights the top torch. A solid, descending stair takes
        // the match back down in one dust run. The diode at its foot reads
        // the powered support under the final dust, saving one level.
        self.on((x, 15, s * 6), &diode)?;
        self.put((x, 15, s * 7), SOLID)?;
        self.put((x, 15, s * 8), torch)?;
        for i in 0..15 {
            self.put((x, 14 - i, s * (9 + i)), SOLID)?;
            self.put((x, 15 - i, s * (9 + i)), DUST)?;
        }
        self.on((x, 0, s * 24), &diode)?;
        self.put((x, 0, s * 25), SOLID)?;
        // Only programmed diodes may feed the output rails. Their
        // isolation prevents one matching term from lighting another.
        for i in 0..8 - t.out.leading_zeros() as i32 {
            let y = 2 * i;
            if i == 1 {
                self.put((x, y - 1, s * 25), DUST)?;
            } else if i > 1 {
                self.on_glass((x, y - 1, s * 25), DUST)?;
            }
            self.on_glass((x, y, s * 26), DUST)?;
            if t.out & (1 << i) != 0 {
                self.on((x, y, s * 27), &diode)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_terms_and_hdl_match_every_entry() {
        let mut state = 0x1453_29ebu32;
        let arbitrary = Lookup::new(|_| {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            (state >> 24) as u8
        });
        for table in [
            Lookup::new(|_| 0),
            Lookup::new(|_| 255),
            Lookup::new(u8::reverse_bits),
            arbitrary,
        ] {
            let expected = table.0;
            let terms = terms(expected);
            let logic = table.build().unwrap();
            let mut sim = logic.simulator().unwrap();
            for (x, &q) in expected.iter().enumerate() {
                let merged = terms
                    .iter()
                    .filter(|t| x as u8 & t.mask == t.value)
                    .fold(0, |v, t| v | t.out);
                assert_eq!(merged, q, "decoded {x}");
                sim.drive("data", x as u64).unwrap();
                assert_eq!(sim.read("q").unwrap(), u64::from(q), "HDL input {x}");
            }
        }
    }

    #[cfg(feature = "mc-tick")]
    #[test]
    fn signed_fixed_point_square_at_the_physical_contacts() {
        let table = Lookup::new(|x| {
            let n = i16::from(x as i8);
            ((n * n + 8) >> 4).min(127) as u8
        });
        let logic = table.build().unwrap();
        let tile = logic.tile().unwrap();
        let east = tile.build.bounds().1 .0;
        let mut physical = crate::verify::simulate(&tile.build, 1000).unwrap();
        physical.sim.discard_recording();
        let mut model = logic.simulator().unwrap();
        let mut last = 0;
        // An odd stride covers every address and toggles several lines at once.
        for i in 0..=u8::MAX {
            let x = i.wrapping_mul(71);
            let real = f64::from(x as i8) / 16.0;
            let expected = (16.0 * real * real).round().min(127.0) as u8;
            model.drive("data", u64::from(x)).unwrap();
            assert_eq!(model.read("q").unwrap(), u64::from(expected));
            for bit in 0..8 {
                let p = (0, 2 * bit, 0);
                assert_eq!(tile.inputs["data"][bit as usize], p);
                if (x ^ last) & (1 << bit) != 0 {
                    physical.use_block(p.0, p.1, p.2);
                }
            }
            assert!(physical.settle(32), "late output for {x}");
            for bit in 0..8 {
                let p = (east, 2 * bit, 0);
                assert_eq!(tile.outputs["q"][bit as usize], p);
                let power = if expected & (1 << bit) == 0 { 0 } else { 15 };
                assert_eq!(physical.power(p.0, p.1, p.2), power, "{x}, bit {bit}");
            }
            last = x;
        }
    }
}
