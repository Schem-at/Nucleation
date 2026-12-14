//! Eight northbound 32-byte RAM tiles with shared address, A, and readback
//! buses. The upper three address bits extend each tile's word decoder,
//! so only one word in the whole array can drive the readback bus.
//! Addresses F0..F7 are regular readable bytes with lamps in their outputs.
use super::{
    core::*,
    datapath::{STORE_X, STORE_Z},
    wire::*,
};
use nucleation_hdl::{
    hardware::Point,
    pla::{repeater, DUST, TORCH},
    Memory, Tile,
};

// These X positions are columns in the control register.
pub const MEMORY_CLOCK: i32 = 64;
pub const ADDRESS: i32 = 68;
pub const INDIRECT: i32 = 100;
pub const LOAD: i32 = 56;
pub const STORE: i32 = 60;

const START: i32 = -58;
const STEP: i32 = 32;
// Alternate rows on opposite sides of a central data rail. The two
// read rails meet five blocks beyond the last address.
const PITCH: i32 = 2;
const LAST_WORD: i32 = 31 * PITCH;
const READ_RAIL: i32 = 0;
const BODY: i32 = -68;
const DAT: i32 = BODY + 10;
const CONTROL_Y: i32 = -25;
const OUT: i32 = -78;
// Swap page numbers 0 and 6 so the peripheral address
// lands at the open end of the west bank. This permutation is its
// own inverse, so the probe mapping uses the same function.
fn page_no(n: i32) -> i32 {
    match n {
        0 => 6,
        6 => 0,
        _ => n,
    }
}

// Physical contacts shared by the layout and the per-edge verifier.
pub(super) fn store_input(bank: i32, bit: i32) -> Point {
    (START + bank * STEP, 2 * bit, BODY + 5)
}

pub(super) fn address_output(bit: i32) -> Point {
    (ADDRESS + 4 * bit, -31, -28)
}

/// Probe the locked repeater, least significant bit at the bottom.
pub fn storage(addr: u8, bit: u8) -> Point {
    (
        START + STEP * page_no(i32::from(addr / 32)) + if addr.is_multiple_of(2) { 2 } else { -2 },
        2 * i32::from(bit),
        BODY - PITCH * i32::from(addr % 32),
    )
}
/// The lamp replaces the output diode immediately after the storage bit.
pub fn lamp(col: u8, bit: u8) -> Point {
    let (x, y, z) = storage(240 + col, bit);
    (x + if col.is_multiple_of(2) { 1 } else { -1 }, y, z)
}

// Tile +X goes north. Its rails are directionless, so only the component
// facings change under the quarter turn.
pub(super) fn turn(s: &str) -> String {
    s.replace("facing=east", "facing=@")
        .replace("facing=south", "facing=east")
        .replace("facing=west", "facing=south")
        .replace("facing=north", "facing=west")
        .replace("facing=@", "facing=north")
}

impl Board {
    fn page(&mut self, bank: i32, tile: &Tile, socket: bool) -> WiringResult {
        let ox = START + STEP * bank;
        for (&(x, y, z), s) in &tile.build.cells {
            let p = (ox + z, y, BODY - x);
            if s.starts_with("minecraft:lever") {
                continue;
            }
            // The first odd read diode feeds the socket. Crop only the
            // four cells at the end of its rail. The next odd word still
            // has the same restoration distance as on the uncut rail.
            if socket && bank == 0 && z == -6 && x < 4 && y >= -1 {
                continue;
            }
            if bank == 7
                && z == if x % 4 == 0 { 3 } else { -3 }
                && (16 * PITCH..24 * PITCH).contains(&x)
                && x % PITCH == 0
                && y >= 0
                && y % 2 == 0
            {
                // The locked repeater strongly powers the lamp, so the same
                // read comparator still sees the actual contents of this byte.
                self.put(p, "minecraft:redstone_lamp[lit=false]")?;
            } else {
                self.put(p, &turn(s))?;
            }
        }
        // Extend both local decoders with the page select signal.
        for (y, edge, dx) in [(-15, 26, -2), (-9, 23, 2)] {
            let r = ox + edge + 4;
            self.put((r, y - 1, BODY + 5), FLOOR)?;
            for u in -4i32..=LAST_WORD + dx {
                if (u - dx).rem_euclid(12) == 1 {
                    self.rep((r, y, BODY - u), "south")?;
                } else {
                    self.on((r, y, BODY - u), DUST)?;
                }
            }
            for word in 0..32 {
                let z = BODY - PITCH * word - dx;
                self.put((r - 1, y, z), GLASS)?;
                self.put((r - 1, y + 1, z), DUST)?;
                self.put((r - 2, y + 1, z), FLOOR)?;
                self.put((r - 2, y + 2, z), TORCH)?;
                // The upper torch must strongly power a solid conductor.
                for k in r - 5..=r - 2 {
                    let n = k - ox - if y == -15 { 0 } else { 4 };
                    if n % 12 == 10 {
                        self.rep((k, y + 4, z), "east")?;
                    } else {
                        self.put((k, y + 3, z), FLOOR)?;
                        self.put((k, y + 4, z), DUST)?;
                    }
                }
            }
        }
        for i in 0..8 {
            self.put(store_input(bank, i), &repeater("south"))?;
        }
        // A branch off this dust clocks the local pulse suppressor. A
        // repeater here would keep the write window open across the
        // next instruction's address change.
        self.put((ox + 3, -15, BODY + 5), DUST)?;
        for dx in [6, 10, 14, 18, 22, 26, 30] {
            self.put((ox + dx, -15, BODY + 5), &repeater("south"))?;
            if dx > 6 {
                self.put((ox + dx - 3, -9, BODY + 5), &repeater("south"))?;
            }
        }
        Ok(())
    }

    // Broadcast one bit in both directions. Each address bit rises to
    // both decoders, while the strobe and store only reach the lower one.
    fn control_line(&mut self, x: i32, dx: i32, z: i32, level: i32) -> WiringResult {
        let name = match dx {
            3 => "strobe",
            6 => "store",
            _ => "addr",
        };
        // The strobe taps sit one block closer to the source alignment.
        let first = if dx == 3 { 2 } else { 1 };
        let dx = dx.min(30);
        for (a, b, d) in [
            (x, START + dx - i32::from(dx == 30), "east"),
            (x, START + 7 * STEP + dx, "west"),
        ] {
            let sign = (b - a).signum();
            for j in 1..=(b - a).abs() {
                let p = (x + j * sign, level, z);
                if j % 16 == first {
                    self.rep(p, d)?;
                } else {
                    self.on(p, DUST)?;
                }
            }
        }
        if dx == 30 {
            return Ok(());
        }
        for bank in 0..8 {
            let x = START + bank * STEP + dx;
            self.rep((x, level, z - 1), "south")?;
            self.riser((x, level, z - 2), 1, 0, -15 - level)?;
            self.path(name, &[(x, -15, z - 2), (x, -15, BODY + 6)], true, true)?;
            if dx > 6 {
                self.rep((x - 1, -15, z - 2), "east")?;
                self.riser((x - 2, -15, z - 2), 0, 1, 6)?;
                self.on((x - 3, -9, z - 2), DUST)?;
                self.path(
                    name,
                    &[(x - 3, -9, z - 2), (x - 3, -9, BODY + 6)],
                    true,
                    true,
                )?;
            }
        }
        Ok(())
    }

    // Compare the upper three address bits once per bank. A mismatch
    // on any of the three rails keeps both local decoders disabled.
    fn select_page(&mut self, bank: i32) -> WiringResult {
        let x = START + bank * STEP + 30;
        let y = CONTROL_Y;
        for bit in 0..3 {
            let z = -47 - bit * 4;
            if page_no(bank) >> bit & 1 != 0 {
                self.put((x, y, z - 1), GLASS)?;
                self.put((x, y + 1, z - 1), DUST)?;
            } else {
                self.on((x - 1, y, z - 1), DUST)?;
                self.put((x - 1, y, z - 2), FLOOR)?;
                self.put(
                    (x, y, z - 2),
                    "minecraft:redstone_wall_torch[facing=east,lit=true]",
                )?;
            }
            self.put((x, y + 1, z - 2), FLOOR)?;
            self.put((x, y + 2, z - 2), TORCH)?;
        }
        for z in -57..=-49 {
            self.put((x, y + 3, z), FLOOR)?;
            self.put((x, y + 4, z), DUST)?;
        }
        self.put((x, y + 4, -58), FLOOR)?;
        self.put(
            (x, y + 4, -59),
            "minecraft:redstone_wall_torch[facing=north,lit=true]",
        )?;
        self.riser((x, y + 4, -60), 1, 0, 6)?;
        self.path("page", &[(x, -15, -60), (x, -15, BODY + 6)], true, true)?;
        self.rep((x - 1, -15, -60), "east")?;
        self.riser((x - 2, -15, -60), 0, 1, 6)?;
        self.on((x - 3, -9, -60), DUST)?;
        self.path(
            "page",
            &[(x - 3, -9, -60), (x - 3, -9, BODY + 6)],
            true,
            true,
        )
    }

    fn descent(&mut self, x: i32, mut y: i32, mut z: i32, low: i32, end: i32) -> WiringResult {
        let mut bend = vec![(x, y, z)];
        while y > low {
            let n = (y - low).min(10);
            z -= 3;
            bend.push((x, y, z));
            z -= n;
            y -= n;
            bend.push((x, y, z));
        }
        bend.push((x, y, end));
        self.path("fan", &bend, true, true)
    }

    // Repeater and comparator gate driven from one inverted control.
    fn valve(&mut self, x: i32, z: i32, face: &str) -> WiringResult {
        for y in -15..0 {
            self.put((x, y, z), if y % 2 == 0 { TORCH } else { FLOOR })?;
        }
        for y in (0..=14).step_by(2) {
            if y == 0 {
                self.put((x, y, z), DUST)?;
            } else {
                self.on((x, y - 1, z + 1), DUST)?;
                self.on((x, y, z), DUST)?;
            }
            self.rep((x + 1, y, z), "west")?;

            self.on(
                (x + 2, y, z),
                &format!("minecraft:comparator[facing={face},mode=subtract,powered=false]"),
            )?;
        }
        Ok(())
    }

    // The instruction supplies zero in the direct address field on an
    // indirect access. B is isolated unless INDIRECT is asserted. Each
    // pair of sources meets behind two diodes before the page fanout.
    fn address_mux(&mut self) -> WiringResult {
        self.climb("indirect", INDIRECT, (BASE, FRONT), (-15, -9), true)?;
        self.valve(INDIRECT, -10, "south")?;
        let b = INDIRECT + 2;
        self.bus("b", &[(b, -6), (b, -9)], true, true)?;
        for i in 0..8 {
            let h = 2 * i;
            let x = ADDRESS + 4 * i;
            self.path(
                "b",
                &[(b, h, -10), (b, h, -12), (x, h, -12), (x, h, -13)],
                true,
                true,
            )?;
            self.riser((x, h, -14), 1, 0, 14 - h)?;
            self.rep((x, 14, -15), "south")?;
            self.riser((x, 14, -16), 1, 0, 4)?;
            self.path("b", &[(x, 18, -16), (x, 18, -20)], true, false)?;
            // Fold the 49-block drop twice within the four-block pitch.
            // Cross over the writeback bus on the outgoing leg, then
            // descend under it before returning to the address column.
            self.path(
                "indirect",
                &[
                    (x, 18, -20),
                    (x, 18, -22),
                    (x, 7, -33),
                    (x + 2, 7, -33),
                    (x + 2, -4, -22),
                    (x + 2, -4, -19),
                    (x + 2, -14, -9),
                    // Turn before the logic control riser.
                    (x + 2, -14, -7),
                    (x, -14, -7),
                    (x, -24, -17),
                    (x, -24, -19),
                    (x, -31, -26),
                    (x, -31, -27),
                ],
                true,
                true,
            )?;
            self.climb("direct", x, (BASE, FRONT), (BASE + 1, -27), true)?;
            self.riser((x, BASE + 1, -28), 1, 0, 2)?;
            // Offset adjacent low address tracks by two in height so
            // their glass branches fit three blocks apart. The page
            // decoder keeps four-block spacing for the wall torches.
            let z = if i < 5 {
                -31 - 3 * i
            } else {
                -47 - 4 * (i - 5)
            };
            self.path("address", &[address_output(i), (x, -31, z + 1)], true, true)?;
            let level = CONTROL_Y + (4 - i).max(0) * 2;
            self.riser((x, -31, z), 0, -1, level + 31)?;
            self.control_line(x, 10 + 4 * i, z, level)?;
        }
        for (x, dx, z) in [(MEMORY_CLOCK, 3, -23), (STORE, 6, -27)] {
            self.climb("ram", x, (BASE, FRONT), (-31, z + 1), true)?;
            self.riser((x, -31, z), 0, -1, 6)?;
            self.control_line(x, dx, z, CONTROL_Y)?;
        }
        Ok(())
    }
    // A crosses above the writeback bus on separate lanes before
    // descending onto the two-block pitch of the RAM data pins.
    fn databus(&mut self) -> WiringResult {
        for i in 0..8 {
            let h = 2 * i;
            let x = STORE_X + 4 * i;
            let z = STORE_Z + 4;
            self.rep((x, h, STORE_Z + 1), "north")?;
            self.riser((x, h, STORE_Z + 2), 1, 0, 14 - h)?;
            self.rep((x, 14, z - 1), "north")?;
            // Fold the last pair of steps along Z to avoid a side contact
            // with the B link. Cross over the ALU and descend into RAM.
            self.riser((x, 14, z), 1, 0, 6)?;
            self.on((x, 21, z + 1), DUST)?;
            self.on((x, 22, z), DUST)?;
            self.path("a", &[(x, 22, z), (x, 22, -22)], true, false)?;
            self.descent(x, 22, -22, h, DAT + 1)?;
            self.on((x, h, DAT), DUST)?;
            for sign in [-1, 1] {
                let target = if sign == 1 { START + 7 * STEP } else { START };
                for j in 1..=(target - x).abs() {
                    let p = (x + sign * j, h, DAT);
                    if j % 16 == 1 {
                        self.rep(p, if sign == 1 { "west" } else { "east" })?;
                    } else {
                        self.on(p, DUST)?;
                    }
                }
            }
            for bank in 0..8 {
                let x = START + bank * STEP;
                self.path("store", &[(x, h, DAT), (x, h, BODY + 6)], true, false)?;
            }
        }
        Ok(())
    }

    // The selected bank enters the westbound line through diodes. Gate
    // it once for LD/LDR, then merge the peripheral output ahead of the NZ tap.
    fn readback(&mut self) -> WiringResult {
        let z = BODY - LAST_WORD - 10;
        for bank in 0..8 {
            let x = START + STEP * bank + READ_RAIL;
            self.bus("q", &[(x, BODY - LAST_WORD - 5), (x, z + 1)], true, true)?;
        }
        for i in 0..8 {
            let y = 2 * i;
            let last = START + 7 * STEP + READ_RAIL;
            for x in (OUT..=last).rev() {
                if (last - x) % 16 == 1 {
                    self.rep((x, y, z), "east")?;
                } else {
                    self.on((x, y, z), DUST)?;
                }
            }
            for a in z + 1..=-61 {
                if (a - z - 5).rem_euclid(16) == 0 || a == -61 {
                    self.rep((OUT, y, a), "north")?;
                } else {
                    self.on((OUT, y, a), DUST)?;
                }
            }
        }
        self.path(
            "load",
            &[(LOAD, BASE, FRONT), (LOAD, BASE, -92), (OUT - 2, BASE, -92)],
            true,
            false,
        )?;
        self.climb("load", OUT - 2, (BASE, -92), (-15, -61), true)?;
        self.valve(OUT - 2, -60, "north")?;
        self.bus(
            "load",
            &[(OUT, -60), (OUT, 24), (-18, 24), (-18, 1)],
            true,
            true,
        )?;
        Ok(())
    }
    pub fn memory(&mut self, socket: bool) -> WiringResult {
        let tile = Memory::ram()
            .word_width(8)
            .depth(32)
            .interleaved()
            .build()?
            .tile()?;
        for bank in 0..8 {
            self.page(bank, &tile, socket)?;
            self.select_page(bank)?;
        }
        self.address_mux()?;
        self.databus()?;
        self.readback()
    }
}
