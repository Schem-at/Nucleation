//! A sparse, combinational control store with perpendicular address, word
//! and output lines. All three planes are generated without routing.
use super::{Hardware, Tile};
use crate::{
    components::Component,
    pla::{repeater, DUST, LEVER_OFF, TORCH},
    Build, HdlError,
};

use std::sync::Arc;

mod below;
mod fold;
mod image;
mod increment;

type Product = (Vec<Option<bool>>, Vec<bool>);

/// A horizontal control ROM. Rows are addressed starting at zero. Each
/// inner vector holds the output bits of one word, least significant first.
/// Missing addresses read zero. Zero words occupy no space in the decoder.
///
/// `addr[i]` enters from positive Z at X = −4(i+1), Y = −8. The address
/// levers share Z = 3N+4 for N nonzero rows. The `q[i]` output at (4i,0,0)
/// points towards negative Z. Each output has a final drive repeater.
pub struct ControlRom {
    hardware: Hardware,
    table: Arc<Table>,
}

struct Table {
    bits: usize,
    width: usize,
    rows: Vec<Product>,
}

impl std::ops::Deref for ControlRom {
    type Target = Hardware;

    fn deref(&self) -> &Hardware {
        &self.hardware
    }
}

impl ControlRom {
    /// Generate a table with 1–8 address bits, 1–128 output bits and up
    /// to 256 rows. An unused high address bit can suppress every output
    /// without duplicating the rows.
    pub fn new(address_bits: usize, words: Vec<Vec<bool>>) -> Result<Self, HdlError> {
        if !(1..=8).contains(&address_bits) || words.len() > 1 << address_bits {
            return Err(HdlError::Parse(
                "control ROM requires 1–8 address bits and a table fitting the address space"
                    .into(),
            ));
        }
        let terms = words
            .into_iter()
            .enumerate()
            .map(|(address, word)| {
                let condition = (0..address_bits)
                    .map(|i| Some(address >> i & 1 != 0))
                    .collect();
                (condition, word)
            })
            .collect();
        Self::patterns(address_bits, terms)
    }

    /// A sum of products over 1–64 inputs, without a truth-table expansion.
    /// Each row specifies a condition in input-bit order and its output
    /// mask. `None` ignores that bit. All matching masks are ORed together.
    /// A condition with no specified bits matches every input.
    ///
    /// Up to 256 terms and 128 outputs are supported. Contacts have the
    /// same names and spacing as [Self::new].
    pub fn patterns(
        address_bits: usize,
        mut rows: Vec<(Vec<Option<bool>>, Vec<bool>)>,
    ) -> Result<Self, HdlError> {
        let width = rows.first().map_or(0, |(_, w)| w.len());
        if !(1..=64).contains(&address_bits)
            || !(1..=128).contains(&width)
            || rows.len() > 256
            || rows
                .iter()
                .any(|(a, w)| a.len() != address_bits || w.len() != width)
        {
            return Err(HdlError::Parse(
                "control table requires 1–256 uniform terms with 1–64 inputs and 1–128 outputs"
                    .into(),
            ));
        }
        rows.retain(|(_, w)| w.contains(&true));
        let mut c = Component::new("control_rom")?;
        let addr = c.input("addr", address_bits)?;
        let zero = c.lut("zero", [], |[]| false)?;
        let one = c.lut("one", [], |[]| true)?;
        let mut q = vec![zero; width];
        for (a, (condition, word)) in rows.iter().enumerate() {
            let mut hit = one;
            for (bit, &pin) in addr.iter().enumerate() {
                let Some(expected) = condition[bit] else {
                    continue;
                };
                hit = c.lut(&format!("row_{a}_{bit}"), [hit, pin], |[ok, v]| {
                    ok && v == expected
                })?;
            }
            for (i, &set) in word.iter().enumerate() {
                if set {
                    q[i] = c.lut(&format!("out_{a}_{i}"), [q[i], hit], |[old, yes]| {
                        old || yes
                    })?;
                }
            }
        }
        c.output("q", &q)?;
        let table = Arc::new(Table {
            bits: address_bits,
            width,
            rows,
        });
        let source = Arc::clone(&table);
        let hardware = Hardware::new(c, move || plane(&source, false))?;
        Ok(Self { hardware, table })
    }

    /// Bring the address lines in from negative Z. The address levers
    /// move to Z=0. All X and Y coordinates and outputs stay the same.
    /// The worst path now crosses the depth of the table twice.
    #[must_use]
    pub fn north_inputs(mut self) -> Self {
        let source = Arc::clone(&self.table);
        self.hardware.generate = Box::new(move || plane(&source, true));
        self
    }

    /// Stack up to `layers` planes with both ports facing north (Z = 0).
    /// The top plane is 12 blocks above the next plane. The first rows
    /// go on the lowest plane. Output positions are unchanged.
    ///
    /// Supply one column per address bit, or an empty slice for the usual
    /// negative columns. Column N places the input lever at (4N, −8, 0).
    /// Columns must be distinct and in −64..=127. An input may run under
    /// the outputs. On rows with several output taps, all tested inputs
    /// must be strictly left of the first tap. A single output can collect
    /// tests from either side.
    ///
    /// Preserve the first `fixed_rows` nonzero terms in order, for example
    /// to keep late signals near the contacts. Remaining rows may be
    /// reordered to shorten wires. Pass the number of rows to keep all.
    ///
    /// ```
    /// use nucleation_hdl::ControlRom;
    /// let table = ControlRom::new(2, vec![vec![true], vec![false], vec![true]])?;
    /// let tile = table.folded(2, &[-1, 0], 0)?.tile()?;
    /// assert_eq!(tile.inputs["addr"][1], (0, -8, 0));
    /// # Ok::<(), nucleation_hdl::HdlError>(())
    /// ```
    pub fn folded(
        self,
        layers: usize,
        columns: &[i32],
        fixed_rows: usize,
    ) -> Result<Hardware, HdlError> {
        fold::build(self, layers, columns, fixed_rows)
    }

    /// Place the [folded table](Self::folded) below its ports, extending
    /// toward negative Z. This leaves room for a datapath directly above
    /// the logic. Output `q[i]` is at (4i, 0, 0) and faces negative Z.
    /// Address levers are at (4 × column, −8, 5). Reserve Z = 0..=9 for
    /// the connections between the table and its contacts. Address bits
    /// descend on solid treads. Paired glass towers return each output,
    /// with a repeater between flights of up to fourteen blocks.
    ///
    /// `drop` measures blocks from the output level to the lowest logic
    /// plane. Use 12 or a multiple of four from 20 to 3072. Each additional
    /// occupied plane rises by 12. Allow for these planes when choosing
    /// clearance above the table.
    ///
    /// ```
    /// use nucleation_hdl::ControlRom;
    /// let table = ControlRom::new(2, vec![vec![true], vec![false], vec![true]])?;
    /// let tile = table.folded_below(2, &[-1, 0], 0, 32)?.tile()?;
    /// assert_eq!(tile.inputs["addr"][1], (0, -8, 5));
    /// assert_eq!(tile.outputs["q"][0], (0, 0, 0));
    /// # Ok::<(), nucleation_hdl::HdlError>(())
    /// ```
    pub fn folded_below(
        self,
        layers: usize,
        columns: &[i32],
        fixed_rows: usize,
        drop: usize,
    ) -> Result<Hardware, HdlError> {
        below::lower(self.folded(layers, columns, fixed_rows)?, drop)
    }

    /// Take ownership of the component and physical generator.
    pub fn into_hardware(self) -> Hardware {
        self.hardware
    }
}

const FLOOR: &str = "minecraft:gray_concrete";
const GLASS: &str = "minecraft:glass";
const GATE: &str = "minecraft:orange_concrete";

fn put(b: &mut Build, x: i32, y: i32, z: i32, state: &str) -> Result<(), HdlError> {
    if b.cells.insert((x, y, z), state.into()).is_some() {
        return Err(HdlError::Layout(format!(
            "control ROM collision at ({x},{y},{z})"
        )));
    }
    Ok(())
}

fn track(b: &mut Build, x: i32, y: i32, z: i32, state: &str) -> Result<(), HdlError> {
    put(b, x, y - 1, z, FLOOR)?;
    put(b, x, y, z, state)
}

fn plane(table: &Table, from_north: bool) -> Result<Tile, HdlError> {
    let pins: Vec<_> = (1..=table.bits as i32).map(|i| -4 * i).collect();
    let side = if from_north { Feed::North } else { Feed::South };
    sheet(table.width, &table.rows, &pins, side)
}

#[derive(Clone, Copy, PartialEq)]
enum Feed {
    North,
    South,
    Stack,
}

// Both the sparse layout and the patchable image use these local row coordinates.
fn word_z(row: usize) -> i32 {
    3 * row as i32 + 4
}

fn tap(row: usize, bit: usize) -> super::Point {
    (4 * bit as i32, -2, word_z(row) - 2)
}

fn sheet(width: usize, rows: &[Product], pins: &[i32], side: Feed) -> Result<Tile, HdlError> {
    let from_north = side != Feed::South;

    let mut t = Tile::default();
    let b = &mut t.build;
    let end = rows.len() as i32 * 3 + 4;
    let north = repeater("south");
    let east = repeater("west");
    let west = repeater("east");
    // Five rows fit between repeaters. Both decoder tap positions
    // require a spare level of power for the side branch. Position
    // repeaters so that the last side tap is at most 14 dust away.
    let south = repeater("north");
    let pin_z = if from_north { 0 } else { end };
    for (i, &x) in pins.iter().enumerate() {
        if side != Feed::Stack {
            track(b, x, -8, pin_z, LEVER_OFF)?;
            t.inputs
                .entry("addr".into())
                .or_default()
                .push((x, -8, pin_z));
        }
        let used = |(p, _): &Product| p[i].is_some();
        if from_north {
            let Some(last) = rows.iter().rposition(used) else {
                continue;
            };
            for z in 1..=3 * last as i32 + 5 {
                track(b, x, -8, z, if z % 15 == 3 { &south } else { DUST })?;
            }
        } else {
            let Some(first) = rows.iter().position(used) else {
                continue;
            };
            for z in 3 * first as i32 + 4..end {
                track(
                    b,
                    x,
                    -8,
                    z,
                    if (end - z - 1) % 15 == 0 {
                        &north
                    } else {
                        DUST
                    },
                )?;
            }
        }
    }
    let mut ends = vec![0; width];
    for (j, (addr, word)) in rows.iter().enumerate() {
        let z = word_z(j);
        // Each mismatch powers a torch under the same row. A glass step
        // tests a one. A wall torch inverts the test for a zero.
        let first = 4 * word.iter().position(|&v| v).unwrap() as i32;
        let last = 4 * word.iter().rposition(|&v| v).unwrap() as i32;
        let mut start = if side == Feed::Stack { first } else { 0 };
        let mut stop = last;
        for (i, &test) in addr.iter().enumerate() {
            let Some(expect) = test else { continue };
            let x = pins[i];
            start = start.min(x + 2);
            stop = stop.max(x + 2);
            if expect {
                put(b, x + 1, -8, z, GLASS)?;
                put(b, x + 1, -7, z, DUST)?;
            } else {
                track(b, x + 1, -8, z + 1, DUST)?;
                put(b, x + 2, -8, z + 1, GATE)?;
                put(
                    b,
                    x + 2,
                    -8,
                    z,
                    "minecraft:redstone_wall_torch[facing=north,lit=true]",
                )?;
            }
            put(b, x + 2, -7, z, GATE)?;
            put(b, x + 2, -6, z, TORCH)?;
        }
        // All taps are at even X. Restore between them at odd X. A
        // single tap can also receive mismatch signals from its right.
        for x in start..=stop {
            let block = if x > last && (x - 1) % 16 == 0 {
                &west
            } else if x < last && (x + 1) % 16 == 0 {
                &east
            } else {
                DUST
            };
            track(b, x, -4, z, block)?;
        }
        // A programmed tap lights its output only when this address
        // matches. Unprogrammed intersections are completely empty.
        for (i, &set) in word.iter().enumerate() {
            if !set {
                continue;
            }
            let (x, y, at) = tap(j, i);
            put(b, x, -4, z - 1, GLASS)?;
            put(b, x, -3, z - 1, DUST)?;
            put(b, x, -3, at, GATE)?;
            put(b, x, y, at, TORCH)?;
            ends[i] = at;
        }
    }
    for (i, last) in ends.into_iter().enumerate() {
        let x = 4 * i as i32;
        if side != Feed::Stack {
            t.outputs.entry("q".into()).or_default().push((x, 0, 0));
        } else if last == 0 {
            continue;
        }
        for z in 0..=last.max(1) {
            track(b, x, 0, z, if z % 15 == 1 { &north } else { DUST })?;
        }
    }
    Ok(t)
}

#[cfg(all(test, feature = "mc-tick"))]
mod tests {
    use super::*;
    use crate::verify::simulate;

    fn check(hw: ControlRom, cases: impl IntoIterator<Item = (u64, u128)>) {
        let mut model = hw.simulator().unwrap();
        let t = hw.tile().unwrap();
        let mut s = simulate(&t.build, 1000).unwrap();
        s.sim.discard_recording();
        let mut max = 0;
        let width = t.outputs["q"].len();
        let bits = t.inputs["addr"].len();
        assert_eq!(t.build.bounds().0, (-4 * bits as i32, -9, 0));
        for (a, expected) in cases {
            for (bit, &(x, y, z)) in t.inputs["addr"].iter().enumerate() {
                if s.powered(x, y, z).unwrap() != (a >> bit & 1 != 0) {
                    s.use_block(x, y, z);
                }
            }
            let start = s.sim.tick_count();
            assert!(s.settle(1000));
            max = max.max(s.sim.tick_count() - start);
            model.drive("addr", a).unwrap();
            for (i, &(x, y, z)) in t.outputs["q"].iter().enumerate() {
                assert_eq!((x, y, z), (4 * i as i32, 0, 0));
                let key = if width == 1 {
                    "q".to_owned()
                } else {
                    format!("q[{i}]")
                };
                let wanted = expected >> i & 1 != 0;
                assert_eq!(model.read(&key).unwrap() != 0, wanted, "{a} {key}");
                assert_eq!(
                    s.on(x, y, z),
                    wanted,
                    "{a} {key}, bits={bits} width={width}"
                );
            }
        }
        eprintln!(
            "{bits} × {width} {} blocks {:?}, max {max} ticks",
            t.build.cells.len(),
            t.build.bounds()
        );
    }

    fn words(bits: usize, width: usize, words: &[u128], north: bool) {
        let rows = words
            .iter()
            .map(|v| (0..width).map(|i| v >> i & 1 != 0).collect())
            .collect();
        let hw = ControlRom::new(bits, rows).unwrap();
        let hw = if north { hw.north_inputs() } else { hw };
        // An odd stride visits every address and changes multiple pins.
        check(
            hw,
            (0..1usize << bits).map(|i| {
                let a = (i * 37) % (1 << bits);
                (a as u64, words.get(a).copied().unwrap_or_default())
            }),
        );
    }

    #[test]
    fn sparse_words_and_padded_addresses() {
        words(1, 1, &[1], false);
        words(1, 2, &[1, 2], true);
        words(2, 3, &[0, 0, 0], false);
        words(3, 7, &[1, 2, 4, 8, 16, 32, 64], true);
        words(
            7,
            56,
            &(0..54u128)
                .map(|i| ((i + 1) * 0x14ab2a8735ccc63) & ((1 << 56) - 1))
                .collect::<Vec<_>>(),
            false,
        );
    }

    #[test]
    fn north_inputs_with_suppression_bit() {
        let data = (0..54u128)
            .map(|i| ((i + 1) * 0xa6af6b4551af7299fedc752b) & ((1 << 96) - 1))
            .collect::<Vec<_>>();
        words(7, 96, &data, true);
    }

    #[test]
    fn north_input_overlap_and_wildcards() {
        let mut terms = vec![];
        for (i, want, mask) in [
            (0, false, 3),
            (1, true, 5),
            (2, false, 12),
            (3, true, 9),
            (4, false, 7),
        ] {
            let mut cond = vec![None; 5];
            cond[i] = Some(want);
            terms.push((cond, (0..4).map(|bit| mask >> bit & 1 != 0).collect()));
        }
        terms.push((vec![None; 5], vec![true, false, false, false]));
        let hw = ControlRom::patterns(5, terms).unwrap().north_inputs();
        check(
            hw,
            (0..32).map(|a| {
                let mut value = 1;
                for (i, mask) in [3, 5, 12, 9, 7].into_iter().enumerate() {
                    if a >> i & 1 == (i % 2) as u64 {
                        value |= mask;
                    }
                }
                (a, value)
            }),
        );
    }

    #[test]
    fn wide_term_without_address_expansion() {
        let mut condition = vec![None; 40];
        condition[39] = Some(false);
        condition[2] = Some(true);
        let hw = ControlRom::patterns(40, vec![(condition, vec![true; 128])]).unwrap();
        check(
            hw,
            [(4, u128::MAX), (4 | (1 << 39), 0), (0, 0), (7, u128::MAX)],
        );
    }

    #[test]
    fn rejects_mismatched_tables() {
        assert!(ControlRom::new(1, vec![vec![false]; 3]).is_err());
        assert!(ControlRom::new(1, vec![vec![]]).is_err());
        assert!(ControlRom::patterns(2, vec![(vec![None], vec![false])]).is_err());
        assert!(ControlRom::patterns(1, vec![(vec![None], vec![true; 129])]).is_err());
    }
}
