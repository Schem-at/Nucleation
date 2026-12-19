//! Center-fed, rectangular address planes inspired by RWM001.
//!
//! One pair of mirrored banks shares a straight stack of rails. The rails
//! carry bits along Z, split at row centers, and run in both X directions.
//! Per-word comparison happens under the rail, leaving the dust continuous.

use crate::{
    pla::{repeater, DUST},
    routing::{board::ArmFlow, BoardRouter},
    HdlError, Tile,
};

/// A 4–8 bit address decoder with an active-low dust contact for each word.
///
/// `address` is little endian. With stable inputs exactly one pin in
/// `reject` is low, including address zero. Output indices are the logical
/// addresses. Use a separate write strobe after both data and address are
/// stable. An address transition can temporarily select more than one word.
///
/// The 8-bit layout uses four rows, each with 16 taps on both arms and two
/// banks per tap. Bits 0–3 select the tap, bit 4 the arm, bit 5 the bank,
/// and bits 6–7 the row. All rows use ordinary binary order.
pub fn mirrored_decoder(bits: usize) -> Result<Tile, HdlError> {
    if !(4..=8).contains(&bits) {
        return Err(HdlError::Layout(
            "mirrored decoder requires 4..=8 address bits".into(),
        ));
    }
    let bits = bits as i32;
    let taps = 1 << (bits / 2);
    let rows = (1 << bits) / (4 * taps);
    let mut r = BoardRouter::new();
    let mut pins = vec![(0, 0, 0); 1 << bits];
    let inlet = 16 * (rows - 1) + 9;
    let mut columns = Vec::new();
    for bit in 0..bits {
        let y = 2 + 2 * bit;
        r.input("address", (0, y, inlet))?;
        for z in 0..inlet {
            let state = if z % 16 == 8 {
                repeater("south")
            } else {
                DUST.into()
            };
            r.put((0, y - 1, z), "minecraft:orange_concrete")?;
            r.put((0, y, z), &state)?;
        }
        for row in 0..rows {
            let z = 16 * row;
            let positions = r.mirrored_arms(
                (0, y, z),
                taps as usize,
                ArmFlow::Distribute,
                ["minecraft:cyan_concrete", "minecraft:blue_concrete"],
            )?;
            if bit == 0 && row == 0 {
                columns = positions;
            }
        }
    }
    for row in 0..rows {
        let z = 16 * row;
        for bank in 0..2 {
            let dz = 2 * bank - 1;
            let facing = if dz < 0 { "south" } else { "north" };
            let torch = if dz < 0 {
                "minecraft:redstone_wall_torch[facing=north,lit=true]"
            } else {
                "minecraft:redstone_wall_torch[facing=south,lit=true]"
            };
            for (index, &(x, _, _)) in columns.iter().enumerate() {
                let word = (2 * row + bank) * 2 * taps + index as i32;
                for bit in 0..bits {
                    let y = 2 * bit + 1;
                    // A zero test repeats the rail support's weak
                    // power. A one test inverts it on the same face.
                    if word & (1 << bit) == 0 {
                        // A torch immediately below a solid support
                        // would back-power the neighboring address rail.
                        if bit > 0 && word & (1 << (bit - 1)) != 0 {
                            r.on((x, y, z + dz), &repeater(facing))?;
                        } else {
                            r.on_solid((x, y, z + dz), &repeater(facing))?;
                        }
                    } else {
                        r.put((x, y, z + dz), torch)?;
                    }
                    if bit == 0 {
                        r.on_solid((x, y, z + 2 * dz), DUST)?;
                    } else {
                        r.on((x, y, z + 2 * dz), DUST)?;
                    }
                    r.on((x, y + 1, z + 3 * dz), DUST)?;
                }
                if bits == 8 {
                    // The bottom mismatch cannot climb 15 steps.
                    // Inject a refreshed copy two levels higher.
                    r.on_solid((x, 6, z + 4 * dz), &repeater(facing))?;
                    r.put((x, 6, z + 5 * dz), "minecraft:purple_concrete")?;
                    r.put((x, 7, z + 5 * dz), DUST)?;
                    r.on((x, 8, z + 4 * dz), DUST)?;
                }
                pins[word as usize] = (x, 2 * bits, z + 3 * dz);
            }
        }
    }
    let mut tile = r.into_tile();
    tile.outputs.insert("reject".into(), pins);
    Ok(tile)
}

/// Attach a fixed data plane to one shared decoder. Width is independent of
/// address size. Missing words read zero, as do unpopulated bit positions.
/// Only ones need tap repeaters. No clock, write path or storage latches.
/// Input `address` and output `q` are little endian.
pub fn mirrored_rom(bits: usize, width: usize, words: &[u64]) -> Result<Tile, HdlError> {
    if !(4..=8).contains(&bits)
        || !(1..=64).contains(&width)
        || words.len() > 1 << bits
        || (width < 64 && words.iter().any(|v| v >> width != 0))
    {
        return Err(HdlError::Layout("ROM requires 4..=8 address bits, 1..=64 data bits and an image fitting both dimensions".into()));
    }
    let mut decoder = mirrored_decoder(bits)?;
    let contacts = decoder.outputs.remove("reject").unwrap();
    let mut r = BoardRouter::from_tile(decoder);
    for (&(x, y, z), &word) in contacts.iter().zip(words) {
        if word == 0 {
            continue;
        }
        let dz = if z.rem_euclid(16) == 3 { 1 } else { -1 };
        let outward = if dz > 0 { "north" } else { "south" };
        let inward = if dz > 0 { "south" } else { "north" };
        // Only a match lights the torch. Launch one vertical line, trimmed
        // to the highest programmed bit, shared by all taps for this word.
        let at = |dy, d| (x, y + dy, z + d * dz);
        r.on_solid(at(0, 1), &repeater(outward))?;
        r.put(at(0, 2), "minecraft:purple_concrete")?;
        r.put(at(1, 2), crate::pla::TORCH)?;
        r.put(at(2, 2), "minecraft:purple_concrete")?;
        r.put(at(3, 2), DUST)?;
        let used = (64 - word.leading_zeros()) as i32;
        for i in 0..used {
            let h = 4 + 2 * i;
            if i > 0 {
                r.on(at(h - 1, 2), DUST)?;
                if i % 6 == 0 && i + 1 < used {
                    // A two-level bypass refreshes the next six taps.
                    r.on_solid(at(h - 1, 3), &repeater(outward))?;
                    r.put(at(h - 1, 4), "minecraft:purple_concrete")?;
                    r.put(at(h, 4), DUST)?;
                    r.on(at(h + 1, 3), DUST)?;
                }
            }
            r.on(at(h, 1), DUST)?;
            if word & (1 << i) != 0 {
                r.on_solid(at(h, 0), &repeater(inward))?;
            }
        }
    }
    let taps = 1i32 << (bits / 2);
    let rows = (1i32 << bits) / (4 * taps);
    for i in 0..width as i32 {
        let y = 2 * bits as i32 + 4 + 2 * i;
        for row in 0..rows {
            for dz in [-1, 1] {
                let z = 16 * row + 2 * dz;
                let color = if i % 2 == 0 {
                    "minecraft:green_concrete"
                } else {
                    "minecraft:lime_concrete"
                };
                r.mirrored_arms((0, y, z), taps as usize, ArmFlow::Collect, [color; 2])?;
            }
        }
        // Merge both arms into a single return bus, then isolate the output.
        for z in -4i32..=16 * (rows - 1) + 2 {
            r.put((0, y - 1, z), "minecraft:green_concrete")?;
            if z.rem_euclid(16) == 13 {
                r.put((0, y, z), &repeater("south"))?;
            } else {
                r.put((0, y, z), DUST)?;
            }
        }
        r.output("q", (0, y, -4));
    }
    Ok(r.into_tile())
}
