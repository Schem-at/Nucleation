//! A memory-mapped column buffer driving a shift display. Writes in either
//! F0..F7 or F8..FF update the same staging bytes. The last byte also
//! launches the shift after the byte has reached the display inputs.
//! Bit 7 of F0 is the top pixel. Send the rightmost column first.
use super::{memory, wire::*};
use nucleation_hdl::{
    hardware::Point,
    pla::{repeater, DUST, TORCH},
    ShiftDisplay,
};

const LEFT: i32 = 216;
const X: i32 = LEFT + 44;
const Z: i32 = -32;
pub(super) const SIZE: usize = 64;
pub(super) type Frame = [u8; SIZE * SIZE / 8];
const SIDE: i32 = X + 8;
const SHIFT: i32 = Z - 2 * SIZE as i32 - 2;
const Y: i32 = -15;
const LINE: i32 = -11;

// Turn the display to face east. Its 128-wide surface fits alongside
// the RAM and its clock enters at the north end of the strip.
fn mount((x, y, z): Point) -> Point {
    (X + z, y, Z - x)
}

pub fn pixel(col: usize, row: usize) -> [Point; 4] {
    ShiftDisplay::new(SIZE, SIZE)
        .pixel(col, row)
        .unwrap()
        .map(mount)
}

impl Board {
    pub fn panel(&mut self) -> WiringResult {
        let tile = ShiftDisplay::new(SIZE, SIZE).build()?.tile()?;
        for (p, state) in tile.build.cells {
            self.put(mount(p), &memory::turn(&state))?;
        }
        for (name, pins) in tile.outputs {
            self.0.outputs.insert(
                format!("panel.{name}"),
                pins.into_iter().map(mount).collect(),
            );
        }
        self.panel_controls()?;
        self.panel_data()?;
        self.panel_shift()?;
        Ok(())
    }
    // Extend the east ends through isolating repeaters. Leave A3 open
    // so both output windows target the same eight bytes.
    fn panel_controls(&mut self) -> WiringResult {
        let (last, _, _) = memory::storage(224, 0);
        let start = last - 2;
        for (index, (dx, y, z)) in [
            (3, -25, -23),
            (6, -25, -27),
            (10, -17, -31),
            (14, -19, -34),
            (18, -21, -37),
            (26, -25, -43),
            (30, -25, -47),
            (30, -25, -51),
            (30, -25, -55),
        ]
        .into_iter()
        .enumerate()
        {
            let rail = -23 - 4 * index as i32;
            self.path(
                "panel.route",
                &[(start + dx, y, z), (200, y, z)],
                true,
                true,
            )?;
            self.riser((201, y, z), 0, 1, Y - y)?;
            self.rep((202, Y, z), "west")?;
            let bend = if index == 3 { 206 } else { 204 };
            self.path(
                "panel.addr",
                &[(202, Y, z), (bend, Y, z), (bend, Y, rail), (209, Y, rail)],
                false,
                false,
            )?;
            // Direct and delayed copies of RAMCLK reach the subtractor
            // six ticks apart, making a write pulse even on identical stores.
            if index == 0 {
                self.rep((210, Y, rail), "west")?;
                self.on(
                    (211, Y, rail),
                    "minecraft:comparator[facing=west,mode=subtract,powered=false]",
                )?;
                for p in [
                    (209, Y, rail + 1),
                    (209, Y, rail + 2),
                    (210, Y, rail + 2),
                    (211, Y, rail + 2),
                ] {
                    self.on(p, DUST)?;
                }
                self.on(
                    (211, Y, rail + 1),
                    &repeater("south").replace("delay=1", "delay=4"),
                )?;
            } else {
                self.on((210, Y, rail), DUST)?;
                self.on((211, Y, rail), DUST)?;
            }
            for x in 212..=LEFT + 28 {
                if (x - 213).rem_euclid(12) == 0 {
                    self.rep((x, Y, rail), "west")?;
                } else {
                    self.on((x, Y, rail), DUST)?;
                }
            }
            // A high signal climbs the glass step. A requested zero
            // goes through a wall torch instead. Each mismatch powers
            // the word's lock bus above the address rails.
            for byte in 0..8 {
                let x = LEFT + 4 * byte;
                if !(2..5).contains(&index) || byte >> (index - 2) & 1 != 0 {
                    self.put((x, Y, rail + 1), GLASS)?;
                    self.put((x, Y + 1, rail + 1), DUST)?;
                } else {
                    self.on((x - 1, Y, rail + 1), DUST)?;
                    self.put((x - 1, Y, rail + 2), FLOOR)?;
                    self.put(
                        (x, Y, rail + 2),
                        "minecraft:redstone_wall_torch[facing=east,lit=true]",
                    )?;
                }
                self.put((x, Y + 1, rail + 2), FLOOR)?;
                self.put((x, Y + 2, rail + 2), TORCH)?;
            }
        }
        for byte in 0..8 {
            let x = LEFT + 4 * byte;
            for z in -53..=-19 {
                self.put((x, LINE - 1, z), FLOOR)?;
                if [-42, -30].contains(&z) {
                    self.put((x, LINE, z), &repeater("north"))?;
                } else {
                    self.put((x, LINE, z), DUST)?;
                }
            }
            self.rep((x, LINE, -18), "north")?;
            self.riser((x, LINE, -17), 1, 0, -LINE)?;
            self.on((x + 1, 0, -16), DUST)?;
            self.on((x + 1, 0, -15), DUST)?;
            self.rep((x + 1, 0, -14), "north")?;
            self.riser((x + 1, 0, -13), -1, 0, 14)?;
            for i in 0..8 {
                self.rep((x + 2, 2 * i, -13), "west")?;
                self.rep((x + 3, 2 * i, -13), "south")?;
            }
        }
        Ok(())
    }

    fn panel_data(&mut self) -> WiringResult {
        let (last, _, body) = memory::storage(224, 0);
        for bit in 0..8 {
            let y = 2 * bit;
            let z = body + 10;
            self.path(
                "panel.data",
                &[(last - 2, y, z), (200, y, z), (200, y, -11), (211, y, -11)],
                true,
                false,
            )?;
            for x in 212..=LEFT + 31 {
                if (x - 213).rem_euclid(12) == 0 {
                    self.rep((x, y, -11), "west")?;
                } else {
                    self.on((x, y, -11), DUST)?;
                }
            }
            for byte in 0..8 {
                let x = LEFT + 4 * byte + 3;
                self.rep((x, y, -12), "south")?;
                // Lift the high bits first. Each lower lane passes
                // under the preceding stair and emerges one pitch
                // below it. Go flat every ten steps to restore power.
                let mut z = -18 - 4 * (7 - bit);
                self.path("panel.out", &[(x, y, -13), (x, y, z + 1)], true, true)?;
                let mut level = y;
                let h = y + 16 * (7 - byte);
                loop {
                    let height = (h - level).min(10);
                    self.riser((x, level, z), 1, 0, height)?;
                    level += height;
                    if level == h {
                        break;
                    }
                    self.rep((x, level, z - 1), "south")?;
                    z -= 2;
                }
                self.path(
                    "panel.column",
                    &[
                        (x, h, z),
                        (x, h, z - 3),
                        (251, h, z - 3),
                        (251, h, -16),
                        (X, h, -16),
                        (X, h, Z + 1),
                    ],
                    true,
                    true,
                )?;
            }
        }
        Ok(())
    }
    // Only the eighth lock line releases the panel. Delay the pulse
    // until the staging latches and the tallest risers have settled.
    fn panel_shift(&mut self) -> WiringResult {
        let x = LEFT + 28;
        self.rep((x + 1, LINE, -19), "west")?;
        self.put((x + 2, LINE, -19), FLOOR)?;
        self.put(
            (x + 3, LINE, -19),
            "minecraft:redstone_wall_torch[facing=east,lit=true]",
        )?;
        for k in 4..=10 {
            self.on(
                (x + k, LINE, -19),
                &repeater("west").replace("delay=1", "delay=4"),
            )?;
        }
        // Route the length of the face below its bottom lamp row,
        // then rise on the outside of the clock contact.
        self.path(
            "panel.shift",
            &[
                (x + 10, LINE, -19),
                (SIDE, LINE, -19),
                (SIDE, LINE, SHIFT - 1),
            ],
            false,
            true,
        )?;
        self.riser((SIDE, LINE, SHIFT - 2), 1, 0, -LINE)?;
        self.path(
            "panel.shift",
            &[
                (SIDE + 1, 0, SHIFT - 2),
                (SIDE + 1, 0, SHIFT),
                (X + 7, 0, SHIFT),
            ],
            true,
            true,
        )
    }
}

pub const PATTERN: &str = include_str!("panel/pattern.asm");
pub const MANDELBROT64: &str = include_str!("panel/mandelbrot64.asm");
pub const STAIRS: &str = include_str!("panel/stairs.asm");

/// The reference is driven only by retired instructions. It never writes
/// to the simulation. Check storage and the actual lamps at the following
/// edge, after the real shift wave has travelled across the panel.
pub struct Monitor {
    enabled: bool,
    staging: [u8; 8],
    columns: [u64; SIZE],
    shifts: usize,
}

impl Monitor {
    pub fn new(chip: &nucleation_hdl::Tile) -> Self {
        Self::empty(chip.outputs.contains_key("panel.dark0"))
    }
    fn empty(enabled: bool) -> Self {
        Self {
            enabled,
            staging: [0; 8],
            columns: [0; SIZE],
            shifts: 0,
        }
    }

    pub fn shifts(&self) -> usize {
        self.shifts
    }

    /// Read the visible panel in row order, with the leftmost pixel in bit 7.
    /// The last check established that all four lamps in each pixel agree.
    pub(super) fn frame(&self, s: &nucleation_hdl::verify::Sim) -> Option<Frame> {
        if !self.enabled {
            return None;
        }
        let mut frame = [0; SIZE * SIZE / 8];
        for (row, bytes) in frame.chunks_exact_mut(SIZE / 8).enumerate() {
            for col in 0..SIZE {
                if super::run::lit(s, pixel(col, row)[0]) {
                    bytes[col / 8] |= 0x80 >> (col % 8);
                }
            }
        }
        Some(frame)
    }

    pub fn issue(&mut self, op: super::isa::Ins, m: &crate::isa::Machine) {
        use super::isa::Op;
        if !self.enabled {
            return;
        }
        let addr = match op.op {
            Op::St => op.b,
            Op::Str => m.regs[op.b as usize],
            _ => return,
        };
        if addr < 0xf0 {
            return;
        }
        let byte = usize::from(addr & 7);
        self.staging[byte] = m.regs[op.a as usize];
        if byte == 7 {
            self.columns.copy_within(..SIZE - 1, 1);
            self.columns[0] = u64::from_be_bytes(self.staging);
            self.shifts += 1;
        }
    }

    pub fn check(&self, s: &nucleation_hdl::verify::Sim, edge: usize) {
        if !self.enabled {
            return;
        }
        for (byte, &v) in self.staging.iter().enumerate() {
            let x = LEFT + 4 * byte as i32 + 3;
            for bit in 0..8 {
                let y = 2 * bit;
                let want = v & (1 << bit) != 0;
                assert_eq!(
                    s.powered(x, y, -13),
                    Some(want),
                    "panel byte {byte}, bit {bit} at {edge}"
                );
                assert_eq!(
                    s.powered(X, y + 16 * (7 - byte as i32), Z + 1),
                    Some(want),
                    "panel input byte {byte}, bit {bit} at {edge}"
                );
            }
        }
        for (col, &data) in self.columns.iter().enumerate() {
            for row in 0..SIZE {
                let want = if data >> (SIZE - 1 - row) & 1 != 0 {
                    "minecraft:redstone_lamp[lit=true]"
                } else {
                    "minecraft:redstone_lamp[lit=false]"
                };
                for (x, y, z) in pixel(col, row) {
                    assert_eq!(
                        s.block(x, y, z),
                        want,
                        "pixel ({col},{row}) at {edge}, lamp ({x},{y},{z})"
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{board, install, isa, run, PERIOD};
    use super::*;

    #[test]
    fn generated_patterns_match_their_geometry() {
        // Each column of Pascal's triangle has odd entries exactly
        // where the row's set bits are a subset of the column's bits.
        for (src, count) in [(STAIRS, 101), (PATTERN, 682)] {
            let program = isa::assemble(src).unwrap();
            let mut machine = crate::isa::Machine::default();
            let mut panel = Monitor::empty(true);
            for _ in 0..count {
                assert!(!machine.halted);
                panel.issue(program[machine.pc as usize], &machine);
                machine.step(&program);
            }
            assert!(machine.halted);
            assert_eq!(panel.shifts(), 64);
            for (x, word) in panel.columns.iter().enumerate() {
                for y in 0..64 {
                    let n = 63 - x;
                    let k = 63 - y;
                    let want = if src == STAIRS {
                        k / 8 <= n / 8 && (k >= 8 || matches!(k, 0 | 7) || matches!(x % 8, 0 | 7))
                    } else {
                        k & !n == 0
                    };
                    assert_eq!(word >> k & 1, u64::from(want), "pixel ({x},{y})");
                }
            }
        }
    }

    #[test]
    fn cartridge_matches_all_mandelbrot_pixels() {
        // Use the actual cartridge encoding and retire each instruction.
        // The expected image below runs every orbit, including the margins
        // that the assembly skips, with no byte packing or loop shortcuts.
        let program = isa::assemble(MANDELBROT64).unwrap();
        assert_eq!(program.len(), 91);
        let image = isa::load(&isa::rom(&program).unwrap()).unwrap();
        let mut machine = crate::isa::Machine::with_square(super::super::peripheral::ADDRESS);
        let mut panel = Monitor::empty(true);
        for _ in 0..87_983 {
            assert!(!machine.halted);
            panel.issue(image[machine.pc as usize], &machine);
            machine.step(&image);
        }
        assert!(machine.halted);
        assert_eq!(panel.shifts(), SIZE);
        let square = |v: i32| ((v * v + 8) / 16).min(127);
        for (col, &column) in panel.columns.iter().enumerate() {
            let cx = col as i32 - 40;
            for row in 0..SIZE {
                let cy = (31 - row as i32).max(row as i32 - 32);
                let (mut x, mut y) = (cx, cy);
                let inside = (0..9).all(|_| {
                    let xx = square(x);
                    let yy = square(y);
                    if xx + yy > 64 {
                        return false;
                    }
                    (x, y) = (xx - yy + cx, square(x + y) - xx - yy + cy);
                    true
                });
                assert_eq!(column >> (63 - row) & 1 != 0, inside, "pixel ({col},{row})");
            }
        }
    }

    fn clock_panel(src: &str, edges: usize, shifts: usize) -> Frame {
        let mut b = Board(board(Some(PERIOD)).unwrap());
        b.panel().unwrap();
        let mut chip = b.0;
        assert!(Monitor::new(&chip).enabled);
        let (face, top, left) = pixel(0, 0)[0];
        let (_, bottom, right) = pixel(SIZE - 1, SIZE - 1)[3];
        assert!(
            !chip.build.cells.keys().any(|&(x, y, z)| {
                x > face && (bottom..=top).contains(&y) && (right..=left).contains(&z)
            }),
            "the screen must be clear from the front"
        );
        assert!(!chip.inputs.keys().any(|s| s.starts_with("panel.")));
        let code = isa::load(&isa::rom(&isa::assemble(src).unwrap()).unwrap()).unwrap();
        install(&mut chip, &isa::fetch_words(&code).unwrap()).unwrap();
        let report = run::verify(&chip, &code, PERIOD, edges + 1).unwrap();
        assert_eq!(report.edges, edges);
        assert_eq!(report.shifts, shifts);
        report.panel.unwrap()
    }
    #[test]
    #[cfg_attr(debug_assertions, ignore = "clock physical display in release mode")]
    fn consecutive_strobes_and_address_aliases() {
        let frame = clock_panel(STAIRS, 110, SIZE);
        // Top step, next step, then the hollow squares along the bottom.
        assert_eq!(&frame[..8], &[0xff, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(&frame[64..72], &[0xff, 0xff, 0, 0, 0, 0, 0, 0]);
        assert_eq!(&frame[496..504], &[0x81; 8]);
        assert_eq!(&frame[504..], &[0xff; 8]);
    }
    #[test]
    #[ignore = "clock all 754 periods of a Pascal frame in release mode"]
    fn pascal_frame() {
        clock_panel(PATTERN, 754, SIZE);
    }

    #[test]
    #[ignore = "clock one full-height MMIO column and both blank margins"]
    fn mandelbrot_column() {
        // Restrict only the x loop bounds. This column has survivors
        // in four separate bytes, exercising both direct and indirect I/O.
        let column = MANDELBROT64
            .replace("LDI R0, 16", "LDI R0, 6")
            .replace("LDI R13, -33", "LDI R13, 5");
        clock_panel(&column, 2_376, 16);
    }

    #[test]
    #[ignore = "clock all 89,360 periods of a full MMIO Mandelbrot frame"]
    fn mandelbrot_frame() {
        let frame = clock_panel(MANDELBROT64, 89_360, SIZE);
        assert_eq!(frame.iter().map(|byte| byte.count_ones()).sum::<u32>(), 572);
    }
}
