//! Short, parallel carry chains. A pair of rising, one-way dust lines
//! records the last set and cancel without a diode between every bit.
use super::*;
use crate::layout::{lanes::Map, orient::Frame};

const LEVELS: usize = 3;
const PITCH: i32 = 4;

/// Recognize G | (P & C), including permutations. C and P are symmetric
/// until we choose which pin continues the preceding cell.
pub(super) fn ports(tt: &[bool]) -> Option<[usize; 3]> {
    if tt.len() != 8 {
        return None;
    }
    for g in 0..3 {
        let a = (g + 1) % 3;
        let b = (g + 2) % 3;
        if tt.iter().enumerate().all(|(i, &v)| {
            let high = |pin: usize| i & (1 << pin) != 0;
            v == (high(g) || high(a) && high(b))
        }) {
            return Some([a, b, g]);
        }
    }
    None
}

// Lay out the ports first. The cell's blocks depend on which rows
// can be joined after the planner assigns cells to words.
pub(super) fn cell(vid: String, ins: Vec<String>) -> Cell {
    Cell {
        vid,
        ins,
        b: Build::default(),
        halves: None,
        pitch: 1,
        gate_gt: 6,
        strength: 15,
        output: (1, 0, 1),
        span: (2, 0, 2),
    }
}

/// Ports are C, G, P. Only the seed needs a physical C input. At a
/// comparator the local G reaches 14 and !P reaches 13, so G wins even
/// when both are true. Earlier levels lose four per row. A seed alone
/// reaches 11 and can never beat a local cancel. Subtraction rejects ties.
fn blocks(seed: bool, more: bool) -> Result<Build, HdlError> {
    let mut b = Build::default();
    if seed {
        row(&mut b, -2, 0, &repeater("west"))?;
        for z in 0..3 {
            row(&mut b, -1, z, DUST)?;
        }
    }
    row(&mut b, -2, 3, &repeater("west"))?;
    for x in -1..=0 {
        row(&mut b, x, 3, DUST)?;
    }
    row(&mut b, -2, 6, DUST)?;
    put(&mut b, (-1, 1, 6), "minecraft:red_concrete")?;
    put(&mut b, (0, 1, 6), WALL)?;
    for (x, z) in [(1, 6), (1, 5), (1, 4)] {
        row(&mut b, x, z, DUST)?;
    }
    row(
        &mut b,
        1,
        3,
        "minecraft:comparator[facing=west,mode=subtract,powered=false]",
    )?;
    row(&mut b, 2, 3, &repeater("west"))?;

    // Alternating glass steps admit power from below and prevent an
    // upper generate or cancel from changing a less significant bit.
    for (x, z, dx, dz) in [(0, 3, 0, -1), (1, 4, 1, 0)] {
        if !seed {
            b.cells.insert((x, 0, z), "minecraft:glass".to_owned());
        }
        if more {
            for y in 1..PITCH {
                let (u, v) = (x + dx * (y % 2), z + dz * (y % 2));
                put(&mut b, (u, y, v), "minecraft:glass")?;
                put(&mut b, (u, y + 1, v), DUST)?;
            }
        }
    }
    Ok(b)
}

#[derive(Default)]
pub(in crate::layout) struct Carries {
    // Index of the previous carry, if the connection can use the glass
    // lines. Other consumers still get a restored, routed Boolean tap.
    previous: BTreeMap<usize, Option<usize>>,
    feeds_next: HashSet<usize>,
}

impl Carries {
    pub fn has_stacks(&self) -> bool {
        !self.feeds_next.is_empty()
    }
    pub fn contains(&self, i: usize) -> bool {
        self.previous.contains_key(&i)
    }
    pub fn insert(&mut self, i: usize, source: Option<usize>) {
        self.previous.insert(i, source);
    }
    pub fn below(&self, i: usize) -> Option<usize> {
        self.previous.get(&i).copied().flatten()
    }
    pub fn feeds_next(&self, i: usize) -> bool {
        self.feeds_next.contains(&i)
    }
    pub fn connect(&mut self, map: &Map, cells: &mut [Cell]) -> Result<(), HdlError> {
        // The graph is topologically ordered. A run ends at a bus cut,
        // a gap, a change of word or the attenuation limit.
        let mut heights = BTreeMap::new();
        for (&k, prev) in &mut self.previous {
            let Some(i) = prev.take() else { continue };
            let h = heights.get(&i).copied().unwrap_or(1);
            if h < LEVELS && map.can_stack(i, k) {
                *prev = Some(i);
                heights.insert(k, h + 1);
                self.feeds_next.insert(i);
            }
        }
        for (&i, prev) in &self.previous {
            cells[i].b = blocks(prev.is_none(), self.feeds_next(i))?;
        }
        Ok(())
    }
    pub fn runs(&self, cells: &[Cell]) -> Vec<Vec<String>> {
        let mut runs = Vec::new();
        for &k in self.previous.keys() {
            if self.feeds_next(k) || self.below(k).is_none() {
                continue;
            }
            let mut chain = vec![cells[k].vid.clone()];
            let mut current = k;
            while let Some(prev) = self.below(current) {
                chain.push(cells[prev].vid.clone());
                current = prev;
            }
            chain.reverse();
            runs.push(chain);
        }
        runs
    }
    pub fn reserve(&self, k: usize, frames: &[Frame], space: &mut Space) -> Result<(), HdlError> {
        if let Some(prev) = self.below(k) {
            let f = frames[k];
            let lower = frames[prev];
            if f.origin != offset(lower.origin, (0, 2, 0))
                || f.forward != lower.forward
                || f.side != lower.side
            {
                return Err(HdlError::Layout("misaligned carry taps".into()));
            }
            // The intermediate plane crosses the center of the cell.
            // Protect the extra step on the cancel side of its output.
            for local in [(0, -1, 0), (0, -1, 1), (0, -1, 2), (1, -1, 1)] {
                let p = f.at(local);
                space.reserve(p, p);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn match_only_and_or_truth_tables() {
        let mut matches = 0;
        for code in 0..=255 {
            let tt: [bool; 8] = std::array::from_fn(|i| code & (1 << i) != 0);
            if let Some([c, p, g]) = ports(&tt) {
                matches += 1;
                for (i, &result) in tt.iter().enumerate() {
                    let bit = |k: usize| i >> k & 1;
                    assert_eq!(result, bit(g) | bit(p) & bit(c) != 0);
                }
            }
        }
        assert_eq!(matches, 3);
    }

    #[cfg(feature = "mc-tick")]
    #[test]
    fn a_stack_settles_all_three_taps_in_six_ticks() {
        let stage = cell("cell".into(), vec![]);
        for level in [2, 15] {
            let left = -3 - (15 - level);
            let mut b = Build::default();
            let mut inputs = vec![];
            for k in 0..LEVELS {
                let y = k as i32 * PITCH;
                let tier = blocks(k == 0, k + 1 < LEVELS).unwrap();
                for (p, s) in tier.cells {
                    put(&mut b, offset(p, (0, y, 0)), &s).unwrap();
                }
                for z in [0, 3, 6] {
                    if z == 0 && k != 0 {
                        continue;
                    }
                    let lever = (left - 2, y + 1, z);
                    inputs.push(lever);
                    put(&mut b, lever, LEVER).unwrap();
                    put(&mut b, (left - 1, y + 1, z), "minecraft:stone").unwrap();
                    for x in left..=-3 {
                        put(&mut b, (x, y, z), "minecraft:stone").unwrap();
                        put(&mut b, (x, y + 1, z), DUST).unwrap();
                    }
                }
                put(&mut b, (3, y, 3), "minecraft:stone").unwrap();
                put(&mut b, (3, y + 1, 3), DUST).unwrap();
            }
            for orientation in 0..8 {
                let f = stage.frame((0, 0, 0), orientation);
                let mut build = Build::default();
                for (&p, s) in &b.cells {
                    put(&mut build, f.along(p), &f.state(s)).unwrap();
                }
                let mut sim = crate::verify::simulate(&build, 1000).unwrap();
                sim.sim.discard_recording();
                let mut last = 0;
                // Include overlapping G and !P, which the Boolean cell
                // must implement even outside a binary adder.
                for mask in (0..128).flat_map(|i| [i, i ^ 127]) {
                    for (j, &lever) in inputs.iter().enumerate() {
                        if (last ^ mask) & (1 << j) != 0 {
                            let (x, y, z) = f.along(lever);
                            sim.use_block(x, y, z);
                        }
                    }
                    last = mask;
                    sim.run_gt(6);
                    let seed = mask & 1 != 0;
                    let mut carry = seed;
                    let mut set = 0i32;
                    let mut cancel = 0i32;
                    for k in 0..LEVELS {
                        let g = mask & (2 << (k * 2)) != 0;
                        let p = mask & (4 << (k * 2)) != 0;
                        carry = g || p && carry;
                        // The seed feeds the first step from the side,
                        // giving strengths 11, 9, 5 along the tower.
                        set = (set - PITCH).max(if g { 14 } else { 0 });
                        cancel = (cancel - PITCH).max(if p { 0 } else { 13 });
                        let rear = if seed { set.max([11, 9, 5][k]) } else { set };
                        let y = k as i32 * PITCH + 1;
                        for (x, z, want) in [
                            (0, 3, rear),
                            (1, 4, cancel),
                            (3, 3, if carry { 15 } else { 0 }),
                        ] {
                            let (x, y, z) = f.along((x, y, z));
                            assert_eq!(sim.power(x,y,z),want,"inputs {mask:07b} level {level} orientation {orientation} bit {k} at {x},{y},{z}");
                        }
                    }
                }
            }
        }
    }
}
