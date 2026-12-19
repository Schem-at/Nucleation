//! Decoded memory planes. X selects a word, Y a bit, and the shared input
//! strip runs down Z=0. A second read port mirrors the first plane across
//! the input. Only the write decoder and input lines need to be shared.
//!
//! Each selected word opens a six-game-tick capture window after the
//! rising edge. Normally data and clock pulses travel together. The
//! folded layout drives data against the clock direction, so its setup
//! and hold margins include the trip to opposite ends of the bank.
//!
//! At the standard lever contacts allow 4 + 2 * ceil(address_bits / 2) game ticks
//! setup. Hold write controls and data for 22 game ticks plus two per
//! extra group of six bits above bit seven. Leave both clock phases at
//! least twelve game ticks and meet setup/hold between successive writes.
//! These margins refer to stable inputs in the Rust simulation.
use super::{memory::Packing, Point, Tile};
use crate::{
    pla::{repeater, DUST, LEVER_OFF, TORCH},
    HdlError,
};

const INTERLEAVED_PITCH: i32 = 2;
const COMPACT_PITCH: i32 = 3;
const FLOOR: &str = "minecraft:gray_concrete";
const GLASS: &str = "minecraft:glass";
const BLOCK: &str = "minecraft:orange_concrete";
const SUBTRACT: &str = "minecraft:comparator[facing=west,mode=subtract,powered=false]";

pub(super) fn word_pitch(width: usize) -> i32 {
    if width > 8 {
        7
    } else {
        4
    }
}

struct Array {
    tile: Tile,
    pitch: i32,
    depth: usize,
}

impl Array {
    fn put(&mut self, p: Point, block: &str) -> Result<(), HdlError> {
        if let Some(prev) = self.tile.build.cells.insert(p, block.into()) {
            return Err(HdlError::Layout(format!(
                "memory collision at {p:?} between {prev} and {block}"
            )));
        }
        Ok(())
    }
    fn on(&mut self, (x, y, z): Point, block: &str) -> Result<(), HdlError> {
        self.put((x, y - 1, z), FLOOR)?;
        self.put((x, y, z), block)
    }
    fn pin(&mut self, p: Point, name: &str) -> Result<(), HdlError> {
        self.on(p, LEVER_OFF)?;
        self.tile.inputs.entry(name.into()).or_default().push(p);
        Ok(())
    }
    fn end(&self) -> i32 {
        self.pitch * (self.depth as i32 - 1)
    }
    // Keep each read tower and its comparator in the same Z plane.
    fn read_offset(&self, word: usize) -> i32 {
        if self.pitch == COMPACT_PITCH && word % 2 == 1 {
            6
        } else {
            4
        }
    }
    // Restore after four compact or six interleaved words. Twelve blocks leave
    // enough power to climb the step between each address tap and torch.
    fn rail(&mut self, start: Point, offset: i32) -> Result<(), HdlError> {
        let (x, y, z) = start;
        let interval = if self.pitch <= COMPACT_PITCH {
            12
        } else {
            self.pitch * 2
        };
        for col in x..=self.end() + offset {
            if (col - offset).rem_euclid(interval) == 1 {
                self.on((col, y, z), &repeater("west"))?;
            } else {
                self.on((col, y, z), DUST)?;
            }
        }
        Ok(())
    }
    // The write bus runs west from the same face as both read outputs.
    // At compact pitch (3), repeaters sit every 15 cells so none lands on a word tap.
    // At standard pitch (4 or 7), spacing repeaters by `2 * pitch` keeps every word
    // tap at strength >= 8 and never replaces a tap cell with a repeater.
    fn folded_data(&mut self, y: i32) -> Result<(), HdlError> {
        let end = self.end();
        self.pin((end + 1, y, 0), "data")?;
        let interval = if self.pitch <= COMPACT_PITCH {
            15
        } else {
            self.pitch * 2
        };
        for x in 0..=end {
            if (end - x) % interval == interval - 1 {
                self.on((x, y, 0), &repeater("east"))?;
            } else {
                self.on((x, y, 0), DUST)?;
            }
        }
        Ok(())
    }
    // A clock transition reaches the rear first. After four redstone ticks
    // a second copy suppresses it at the side for the rest of the high phase.
    fn pulse(&mut self, y: i32, z: i32) -> Result<(), HdlError> {
        self.pin((-5, y, z), "clk")?;
        self.on((-4, y, z), &repeater("west"))?;
        self.on((-3, y, z), SUBTRACT)?;
        self.on(
            (-3, y, z - 1),
            &repeater("north").replace("delay=1", "delay=4"),
        )?;
        for (x, dz) in [(-5, -1), (-5, -2), (-4, -2), (-3, -2)] {
            self.on((x, y, z + dz), DUST)?;
        }
        Ok(())
    }
    // One rail per address bit. A glass step tests a requested one and
    // a wall torch tests a requested zero. Either lights the upper torch
    // on mismatch, keeping the word locked or suppressing the read tap.
    // The write decoder also requires a high enable and clock pulse.
    fn decode(&mut self, port: Option<usize>, sign: i32, reads: usize) -> Result<(), HdlError> {
        let write = port.is_none();
        let y = if write { -15 } else { -9 };
        let base = if write { 0 } else { 4 };
        let dx = if write { -2 } else { 2 };
        let bits = (usize::BITS - (self.depth - 1).leading_zeros()) as i32;
        let prefix = if write { 2 } else { 0 };
        let lines = bits + prefix;
        if lines == 0 {
            return Ok(());
        }
        let address = port.map_or_else(|| "write_addr".to_owned(), |p| format!("read_addr{p}"));
        // The two direct controls need only three blocks each. Address
        // taps reserve an extra gap to isolate the optional wall torch.
        let track = |i: i32| 3 + 4 * i - i32::from(write && i > 0);
        for i in 0..lines {
            let z = sign * (base + track(i));
            let start = if write && i == 0 {
                self.pulse(y, z)?;
                -2
            } else {
                self.pin((-5, y, z), if i < prefix { "enable" } else { &address })?;
                -4
            };
            self.rail((start, y, z), dx)?;
            let mut previous_stem = None;
            for word in 0..self.depth {
                let x = word as i32 * self.pitch + dx;
                if i < prefix || (word >> (i - prefix)) & 1 == 1 {
                    self.put((x, y, z - sign), GLASS)?;
                    self.put((x, y + 1, z - sign), DUST)?;
                } else {
                    // At two-block pitch the left spur can land beside
                    // a repeater, which cannot drive it sideways. Borrow
                    // the right spur instead. Two neighboring zero tests
                    // can then share the same powered block.
                    let right = self.pitch == INTERLEAVED_PITCH && (x - dx).rem_euclid(12) == 2;
                    let src = if right { x + 1 } else { x - 1 };
                    if right && word + 1 == self.depth {
                        // A partial final group can need an inverted
                        // literal one block past the last word.
                        self.on((src, y, z), DUST)?;
                    }
                    if previous_stem != Some(src) {
                        previous_stem = Some(src);
                        self.on((src, y, z - sign), DUST)?;
                        if self.pitch == INTERLEAVED_PITCH {
                            // A lid prevents this wire from turning up a
                            // neighboring glass step and missing its torch.
                            self.put((src, y + 1, z - sign), FLOOR)?;
                        }
                        self.put((src, y, z - 2 * sign), BLOCK)?;
                    }
                    self.put(
                        (x, y, z - 2 * sign),
                        if right {
                            "minecraft:redstone_wall_torch[facing=west,lit=true]"
                        } else {
                            "minecraft:redstone_wall_torch[facing=east,lit=true]"
                        },
                    )?;
                }
                self.put((x, y + 1, z - 2 * sign), BLOCK)?;
                self.put((x, y + 2, z - 2 * sign), TORCH)?;
            }
        }
        for word in 0..self.depth {
            let x = word as i32 * self.pitch + dx;
            // A single address bit still needs two dust cells. A lone
            // dot cannot drive the block beside the first torch.
            let outer_read = !write && self.read_offset(word) == 6;
            for n in 1..=(track(lines - 1) - 2).max(2) {
                // The outer read tower occupies the second position.
                // Feed its base from Z=5 and, on larger arrays, Z=7.
                if outer_read && n == 2 {
                    continue;
                }
                let p = (x, y + 4, sign * (base + n));
                if n % 12 == 10 && n < track(lines - 1) - 2 {
                    self.on(p, &repeater(forward(-sign)))?;
                } else {
                    self.on(p, DUST)?;
                }
            }
            if self.pitch == INTERLEAVED_PITCH {
                self.interleaved_select(x, word, write)?;
            } else if write {
                self.riser(x, 0, -11)?;
                // Only the second read port has a second storage copy.
                // A parallel-output bank also has just one lock receiver.
                for &dz in &[1, -1][..reads.max(1)] {
                    self.on((x, -5, dz), DUST)?;
                    self.riser(x, 2 * dz, -5)?;
                }
            } else if outer_read {
                self.on((x, -5, 4 * sign), DUST)?;
                self.riser(x, 6 * sign, -5)?;
            } else {
                self.riser(x, base * sign, -5)?;
            }
        }
        Ok(())
    }
    fn riser(&mut self, x: i32, z: i32, y: i32) -> Result<(), HdlError> {
        for (i, block) in [BLOCK, TORCH, BLOCK, TORCH, BLOCK, DUST]
            .into_iter()
            .enumerate()
        {
            self.put((x, y + i as i32, z), block)?;
        }
        Ok(())
    }
    // Each glass step loses one level. The first eight taps see 15..1.
    // Two taps before exhaustion, a parallel repeater and four-step
    // detour return strength 11 to the original column, enough for six
    // more taps. The word spacing leaves room beside the bypass.
    fn step(
        &mut self,
        (x, y, z): Point,
        bit: usize,
        write: bool,
        sign: i32,
    ) -> Result<(), HdlError> {
        if bit == 0 {
            return Ok(());
        }
        if bit < 8 || !(bit - 8).is_multiple_of(6) {
            // At three blocks per word the adjacent X position is
            // occupied by the next word. Fold the write stair towards
            // the output. Both read stair variants step through Z = ±5.
            let (a, b) = if self.pitch == COMPACT_PITCH {
                if write {
                    (x, z + sign)
                } else {
                    (x, 5 * sign)
                }
            } else {
                (x + if write { -1 } else { 1 }, z)
            };
            self.put((a, y - 2, b), GLASS)?;
            self.put((a, y - 1, b), DUST)?;
            self.put((x, y - 1, z), GLASS)?;
            self.put((x, y, z), DUST)?;
        } else {
            let dz = if write { sign } else { -sign };
            let mid = x + if write { 1 } else { -1 };
            self.on((x, y - 4, z + dz), &repeater(forward(dz)))?;
            self.on((x, y - 4, z + 2 * dz), DUST)?;
            for (u, v, w) in [
                (mid, y - 3, z + 2 * dz),
                (x, y - 2, z + 2 * dz),
                (x, y - 1, z + dz),
                (x, y, z),
            ] {
                self.put((u, v - 1, w), GLASS)?;
                self.put((u, v, w), DUST)?;
            }
        }
        Ok(())
    }
    // The middle of three repeaters stores the bit. Each read decoder
    // gates its own copy through a subtract comparator and a diode. ROM
    // replaces the input chain by a constant at the comparator's rear.
    fn slice(
        &mut self,
        bit: usize,
        reads: usize,
        rom: Option<&[Vec<bool>]>,
    ) -> Result<(), HdlError> {
        let y = 2 * bit as i32;
        if self.pitch == INTERLEAVED_PITCH {
            return self.interleaved_slice(bit);
        }
        for port in 0..reads.max(1) {
            let sign = if port == 0 { 1 } else { -1 };
            let diode = repeater(forward(sign));
            // Keep one clear track between the read stairs and the bus.
            let compact = self.pitch == COMPACT_PITCH;
            let rail = if compact { 8 } else { 6 };
            let chain = if compact { 2 } else { 3 };
            let gate = format!(
                "minecraft:comparator[facing={},mode=subtract,powered=false]",
                forward(sign)
            );
            for word in 0..self.depth {
                let x = self.pitch * word as i32;
                if let Some(rom) = rom {
                    if rom[word][bit] {
                        self.put((x, y, 3 * sign), "minecraft:redstone_block")?;
                    }
                } else {
                    self.step((x - 2, y, 2 * sign), bit, true, sign)?;
                    self.on((x - 1, y, 2 * sign), &repeater("west"))?;
                    for dz in 1..=chain {
                        self.on((x, y, dz * sign), &diode)?;
                    }
                }
                if reads == 0 {
                    // Direct taps keep every stored bit visible. A pixel or
                    // any other consumer can face the output side (+Z).
                    // Wide arrays route lock repeaters up glass beside Z=4.
                    // A tap there can pick up a lock signal or turn sideways.
                    // Keep a diode at the crossing and expose dust beyond it.
                    let z = if rom.is_none() && self.pitch > 4 {
                        self.on((x, y, 4), &diode)?;
                        5
                    } else {
                        4
                    };
                    let tap = (x, y, z);
                    self.on(tap, DUST)?;
                    self.tile
                        .outputs
                        .entry(format!("q{word}"))
                        .or_default()
                        .push(tap);
                    continue;
                }
                // At pitch three the read stair is directly beside the
                // next word. Stagger subtract gates so its dust touches
                // a repeater, never another comparator's side input.
                let select = self.read_offset(word);
                if self.depth > 1 {
                    self.step((x + 2, y, select * sign), bit, false, sign)?;
                    self.on((x + 1, y, select * sign), &repeater("east"))?;
                }
                if compact {
                    // Diodes and comparators both strongly power the
                    // next block. Alternate them with solid blocks so
                    // either gate position has the same delay.
                    for z in [3, 5, 7] {
                        self.put((x, y, z * sign), BLOCK)?;
                    }
                    for z in [4, 6] {
                        self.on((x, y, z * sign), if z == select { &gate } else { &diode })?;
                    }
                } else {
                    self.on((x, y, 4 * sign), &gate)?;
                    self.on((x, y, 5 * sign), &diode)?;
                }
            }
            if reads == 0 {
                return Ok(());
            }
            let end = self.end() + 1;
            let interval = if compact { 15 } else { 2 * self.pitch };
            for x in 0..=end {
                if x % interval == 2 {
                    self.on((x, y, rail * sign), &repeater("west"))?;
                } else {
                    self.on((x, y, rail * sign), DUST)?;
                }
            }
            self.tile
                .outputs
                .entry(format!("q{port}"))
                .or_default()
                .push((end, y, rail * sign));
        }
        Ok(())
    }
}
// Minecraft uses the direction of the input to name a diode.
fn forward(sign: i32) -> &'static str {
    if sign > 0 {
        "north"
    } else {
        "south"
    }
}
pub(super) fn generate(
    width: usize,
    depth: usize,
    reads: usize,
    rom: Option<&[Vec<bool>]>,
    packing: Packing,
) -> Result<Tile, HdlError> {
    let pitch = match packing {
        Packing::Standard | Packing::EastData => word_pitch(width),
        Packing::Compact | Packing::Folded => COMPACT_PITCH,
        Packing::Interleaved => INTERLEAVED_PITCH,
    };
    if reads > 2 || !(1..=64).contains(&width) || !(1..=256).contains(&depth) {
        return Err(HdlError::Unsupported(
            "memory tiles support 1..=64 bits, 1..=256 words and parallel outputs or one or two read ports".into(),
        ));
    }
    if let Some(rows) = rom {
        if rows.len() != depth || rows.iter().any(|row| row.len() != width) {
            return Err(HdlError::Parse("invalid ROM dimensions".into()));
        }
    }
    let mut array = Array {
        tile: Tile::default(),
        pitch,
        depth,
    };
    if rom.is_none() {
        array.decode(None, 1, reads)?;
    }
    for port in 0..reads {
        array.decode(Some(port), if port == 0 { 1 } else { -1 }, reads)?;
    }
    for bit in 0..width {
        let y = 2 * bit as i32;
        if matches!(packing, Packing::Folded | Packing::EastData) {
            array.folded_data(y)?;
        } else if rom.is_none() {
            array.pin((-5, y, 0), "data")?;
            array.rail((-4, y, 0), 0)?;
        }
        array.slice(bit, reads, rom)?;
    }
    Ok(array.tile)
}

mod interleaved;
#[cfg(all(test, feature = "mc-tick"))]
mod tests;
