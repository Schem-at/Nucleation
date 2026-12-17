//! Physical `mc-tick` verification, exhaustive crosstalk DRC, and geometry/latency
//! benchmarks for [`BarrelDisplay`] (4×4, 16×16, and 64×64).
#![warn(missing_docs)]

pub use nucleation_hdl::{components, hardware, pla, HdlError};

#[path = "../src/hardware/barrel_display.rs"]
mod barrel_display;

use barrel_display::{BarrelDisplay, FACE_Z};
use nucleation_hdl::hardware::{MmioDisplay64, ShiftDisplay, Tile};
use std::collections::BTreeMap;

fn is_dust(state: &str) -> bool {
    state.starts_with("minecraft:redstone_wire")
}

fn is_solid_opaque(state: &str) -> bool {
    let base = state.split('[').next().unwrap_or(state);
    matches!(
        base,
        "minecraft:orange_concrete"
            | "minecraft:light_gray_concrete"
            | "minecraft:gray_concrete"
            | "minecraft:yellow_concrete"
            | "minecraft:cyan_concrete"
            | "minecraft:stone"
            | "minecraft:barrel"
            | "minecraft:target"
            | "minecraft:redstone_lamp"
    )
}

/// Exhaustive horizontal + diagonal dust crosstalk DRC + unintended wall-torch upward bleed check.
///
/// Note: The dual lamp-driver wall torches at `z = FACE_Z - 1` (`14`) intentionally sit directly
/// beneath `SOLID` upper-lamp posts at `(x, y + 1, 14)` so one torch powers both the lower and
/// upper lamps of a 2×2 pixel without strongly powering either lamp. Every other wall torch in
/// the tile must have no opaque solid block directly above it.
fn assert_crosstalk_drc(name: &str, tile: &Tile) {
    let cells = &tile.build.cells;
    let labels = &tile.build.labels;
    let mut dust_count = 0usize;
    let mut violations = Vec::new();
    let mut by_net: BTreeMap<&str, usize> = BTreeMap::new();

    for (&(x, y, z), state) in cells {
        if state.starts_with("minecraft:redstone_wall_torch") && z != FACE_Z - 1 {
            if let Some(above) = cells.get(&(x, y + 1, z)) {
                if is_solid_opaque(above) {
                    violations.push(format!(
                        "torch upward bleed: solid {above} above wall torch at ({x},{y},{z})"
                    ));
                }
            }
        }
        if !is_dust(state) {
            continue;
        }
        dust_count += 1;
        let Some(net) = labels.get(&(x, y, z)) else {
            violations.push(format!("unlabeled dust at ({x},{y},{z})"));
            continue;
        };
        *by_net.entry(net.as_str()).or_insert(0) += 1;

        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            // Horizontal adjacency (dy = 0): always connects in Minecraft.
            let h = (x + dx, y, z + dz);
            if let Some(ns) = cells.get(&h) {
                if is_dust(ns) {
                    let other = labels.get(&h).map(String::as_str).unwrap_or("<unlabeled>");
                    if other != net.as_str() {
                        violations.push(format!(
                            "horizontal dust crosstalk: ({x},{y},{z})[{net}] <-> ({},{},{})[{other}]",
                            h.0, h.1, h.2
                        ));
                    }
                }
            }

            // Diagonal upward adjacency (dy = +1): connects unless cut by an opaque solid block
            // at (x, y + 1, z).
            let u = (x + dx, y + 1, z + dz);
            if let Some(ns) = cells.get(&u) {
                if is_dust(ns) {
                    let cut = cells
                        .get(&(x, y + 1, z))
                        .is_some_and(|above| is_solid_opaque(above));
                    if !cut {
                        let other = labels.get(&u).map(String::as_str).unwrap_or("<unlabeled>");
                        if other != net.as_str() {
                            violations.push(format!(
                                "diagonal dust crosstalk: ({x},{y},{z})[{net}] -> ({},{},{})[{other}]",
                                u.0, u.1, u.2
                            ));
                        }
                    }
                }
            }
        }
    }

    println!(
        "{name} DRC: checked {dust_count} dust blocks across {} nets, {} violations",
        by_net.len(),
        violations.len()
    );
    if !violations.is_empty() {
        for v in violations.iter().take(20) {
            eprintln!("  DRC VIOLATION: {v}");
        }
        panic!("{name} failed crosstalk DRC with {} violations", violations.len());
    }
}

#[test]
fn barrel_display_logical_and_geometry_drc() {
    // 1. Structural logical simulator verification on 4x4.
    let disp4 = BarrelDisplay::new(4, 4);
    let hw4 = disp4.build().expect("build 4x4 BarrelDisplay");
    let tile4 = hw4.tile().expect("generate and check 4x4 BarrelDisplay tile");
    assert_crosstalk_drc("BarrelDisplay(4x4)", &tile4);

    let ((x0, y0, z0), (x1, y1, z1)) = tile4.build.bounds();
    let dz4 = z1 - z0 + 1;
    println!(
        "BarrelDisplay(4x4): blocks={}, bounds=({x0}..={x1}, {y0}..={y1}, {z0}..={z1}), dz={dz4}",
        tile4.build.cells.len()
    );
    assert!(dz4 <= 16, "4x4 Z depth {dz4} exceeded 16 blocks");

    let mut lsim = hw4.simulator().expect("4x4 logical simulator");
    let pattern = [0b1010u64, 0b0101, 0b1100, 0b0011];
    for &col in &[2usize, 0, 3, 1] {
        lsim.drive("col_addr", col as u64).unwrap();
        lsim.drive("data", pattern[col]).unwrap();
        lsim.drive("we", 1).unwrap();
        lsim.tick();
    }
    for col in 0..4 {
        let got = lsim.read(&format!("dark{col}")).unwrap();
        let want = (!pattern[col]) & 0b1111;
        assert_eq!(got, want, "logical dark{col} mismatch");
    }
    // Check write-inhibit (we = 0) holds state.
    lsim.drive("col_addr", 2).unwrap();
    lsim.drive("data", 0b0000).unwrap();
    lsim.drive("we", 0).unwrap();
    lsim.tick();
    assert_eq!(lsim.read("dark2").unwrap(), (!pattern[2]) & 0b1111);

    // 2. 16x16 tile + DRC check.
    let disp16 = BarrelDisplay::new(16, 16);
    let tile16 = disp16.build().expect("build 16x16").tile().expect("tile 16x16");
    assert_crosstalk_drc("BarrelDisplay(16x16)", &tile16);
    let ((_, _, z16_0), (_, _, z16_1)) = tile16.build.bounds();
    assert!(z16_1 - z16_0 + 1 <= 16, "16x16 Z depth exceeded 16");

    // 3. 64x64 full-scale geometry, crosstalk DRC, and comparison with ShiftDisplay(64,64) & MmioDisplay64.
    let disp64 = BarrelDisplay::new(64, 64);
    let tile64 = disp64.tile().expect("generate 64x64 BarrelDisplay tile");
    assert_crosstalk_drc("BarrelDisplay(64x64)", &tile64);

    let ((bx0, by0, bz0), (bx1, by1, bz1)) = tile64.build.bounds();
    let (bdx, bdy, bdz) = (bx1 - bx0 + 1, by1 - by0 + 1, bz1 - bz0 + 1);
    let bblocks = tile64.build.cells.len();
    assert!(bdz <= 16, "64x64 Z depth {bdz} exceeded 16 blocks");

    // Verify all 64x64 pixel lamp positions are present and unobstructed on +Z.
    for col in 0..64 {
        for row in 0..64 {
            let pts = disp64.pixel(col, row).expect("valid pixel");
            for (lx, ly, lz) in pts {
                assert_eq!(lz, FACE_Z);
                assert_eq!(
                    tile64.build.cells.get(&(lx, ly, lz)).map(String::as_str),
                    Some("minecraft:redstone_lamp[lit=false]")
                );
                assert!(
                    !tile64.build.cells.contains_key(&(lx, ly, lz + 1)),
                    "lamp face obstructed at ({lx},{ly},{})",
                    lz + 1
                );
            }
        }
    }

    // Compare against ShiftDisplay(64, 64) and MmioDisplay64.
    let shift64 = ShiftDisplay::new(64, 64).build().unwrap().tile().unwrap();
    let ((sx0, sy0, sz0), (sx1, sy1, sz1)) = shift64.build.bounds();
    let (sdx, sdy, sdz) = (sx1 - sx0 + 1, sy1 - sy0 + 1, sz1 - sz0 + 1);
    let sblocks = shift64.build.cells.len();

    let mmio64 = MmioDisplay64::new().tile().unwrap();
    let ((mx0, my0, mz0), (mx1, my1, mz1)) = mmio64.build.bounds();
    let (mdx, mdy, mdz) = (mx1 - mx0 + 1, my1 - my0 + 1, mz1 - mz0 + 1);
    let mblocks = mmio64.build.cells.len();

    println!("=== 64x64 Display Comparison ===");
    println!("  BarrelDisplay(64,64) [random-access]: dims={bdx}x{bdy}x{bdz}, Z={bz0}..={bz1} (depth={bdz}), blocks={bblocks}");
    println!("  ShiftDisplay(64,64)  [shift-only]   : dims={sdx}x{sdy}x{sdz}, Z={sz0}..={sz1} (depth={sdz}), blocks={sblocks}");
    println!("  MmioDisplay64        [shift+MMIO]   : dims={mdx}x{mdy}x{mdz}, Z={mz0}..={mz1} (depth={mdz}), blocks={mblocks}");
}

#[cfg(feature = "mc-tick")]
mod phys {
    use super::*;
    use nucleation_hdl::verify::{simulate, Sim};
    use std::time::Instant;

    fn set_bus(sim: &mut Sim, pins: &[(i32, i32, i32)], val: u64) {
        for (bit, &(x, y, z)) in pins.iter().enumerate() {
            let want = ((val >> bit) & 1) != 0;
            let cur = sim.powered(x, y, z).unwrap_or(false);
            if cur != want {
                sim.use_block(x, y, z);
            }
        }
    }

    fn lamp_lit(sim: &Sim, (x, y, z): (i32, i32, i32)) -> bool {
        sim.block(x, y, z).contains("lit=true")
    }

    fn read_screen(sim: &Sim, disp: BarrelDisplay) -> Vec<u64> {
        let mut cols = vec![0u64; disp.cols()];
        for col in 0..disp.cols() {
            let mut col_bits = 0u64;
            for row in 0..disp.rows() {
                let pts = disp.pixel(col, row).unwrap();
                let states: [bool; 4] = [
                    lamp_lit(sim, pts[0]),
                    lamp_lit(sim, pts[1]),
                    lamp_lit(sim, pts[2]),
                    lamp_lit(sim, pts[3]),
                ];
                assert!(
                    states.iter().all(|&s| s == states[0]),
                    "inconsistent 2x2 lamps at pixel ({col},{row}): {states:?} coords={pts:?}"
                );
                if states[0] {
                    col_bits |= 1u64 << row;
                }
            }
            cols[col] = col_bits;
        }
        cols
    }

    fn read_dark_taps(sim: &Sim, tile: &Tile, cols: usize, rows: usize) -> Vec<u64> {
        let mut out = vec![0u64; cols];
        for col in 0..cols {
            let pins = &tile.outputs[&format!("dark{col}")];
            let mut v = 0u64;
            for (row, &(x, y, z)) in pins.iter().enumerate().take(rows) {
                if sim.on(x, y, z) {
                    v |= 1u64 << row;
                }
            }
            out[col] = v;
        }
        out
    }

    /// Perform one random-access column write and return total elapsed ticks until quiescent.
    fn write_column(
        sim: &mut Sim,
        tile: &Tile,
        col: usize,
        data: u64,
        we: bool,
        settle_budget: u64,
    ) -> u64 {
        let addr_pins = &tile.inputs["col_addr"];
        let data_pins = &tile.inputs["data"];
        let we_pin = &tile.inputs["we"];
        let clk_pin = &tile.inputs["clk"];

        // 1. Set address, data, and write-enable with clk = 0; settle setup propagation.
        set_bus(sim, clk_pin, 0);
        set_bus(sim, addr_pins, col as u64);
        set_bus(sim, data_pins, data);
        set_bus(sim, we_pin, u64::from(we));
        assert!(sim.settle(settle_budget), "setup did not settle within {settle_budget} gt");

        // 2. Measure exact write latency from clk rising edge to quiescent lamp face.
        let t_before = sim.sim.tick_count();
        set_bus(sim, clk_pin, 1);
        assert!(
            sim.settle(settle_budget),
            "clk rising write did not settle within {settle_budget} gt"
        );
        let write_gt = sim.sim.tick_count() - t_before;

        // 3. Return clk to 0 and settle.
        set_bus(sim, clk_pin, 0);
        assert!(
            sim.settle(settle_budget),
            "clk falling edge did not settle within {settle_budget} gt"
        );
        write_gt
    }

    #[test]
    fn barrel_display_4x4_physical_mc_tick() {
        let disp = BarrelDisplay::new(4, 4);
        let tile = disp.build().unwrap().tile().unwrap();
        let mut sim = simulate(&tile.build, 200).expect("simulate 4x4 BarrelDisplay");

        // At startup (all levers 0), every pixel must settle DARK (all 4 lamps off).
        let init = read_screen(&sim, disp);
        assert_eq!(init, vec![0, 0, 0, 0], "initial 4x4 screen must be dark");

        // 1. Write distinct checkerboard & diagonal patterns in arbitrary non-sequential order:
        //    col 2, col 0, col 3, col 1.
        let mut expected = vec![0u64; 4];
        let writes = [
            (2usize, 0b1010u64),
            (0, 0b0101),
            (3, 0b1001),
            (1, 0b0110),
        ];
        let mut max_write_gt = 0u64;
        for (col, val) in writes {
            let gt = write_column(&mut sim, &tile, col, val, true, 200);
            max_write_gt = max_write_gt.max(gt);
            expected[col] = val;
            let got = read_screen(&sim, disp);
            assert_eq!(
                got, expected,
                "after writing col {col} = {val:#06b}: got {got:#x?}, expected {expected:#x?}"
            );
            let dark = read_dark_taps(&sim, &tile, 4, 4);
            let want_dark: Vec<u64> = expected.iter().map(|&v| (!v) & 0b1111).collect();
            assert_eq!(dark, want_dark, "dark taps mismatch after col {col}");
        }

        // 2. Overwrite col 2 (both 1->0 and 0->1 transitions: 1010 -> 0101) and verify NO neighbor changes!
        let gt = write_column(&mut sim, &tile, 2, 0b0101, true, 200);
        max_write_gt = max_write_gt.max(gt);
        expected[2] = 0b0101;
        assert_eq!(
            read_screen(&sim, disp),
            expected,
            "overwrite 1->0 and 0->1 on col 2 disturbed a neighbor"
        );

        // 3. Overwrite col 0 to all-1s (1111) then col 3 to all-0s (0000).
        write_column(&mut sim, &tile, 0, 0b1111, true, 200);
        expected[0] = 0b1111;
        assert_eq!(read_screen(&sim, disp), expected);

        write_column(&mut sim, &tile, 3, 0b0000, true, 200);
        expected[3] = 0b0000;
        assert_eq!(read_screen(&sim, disp), expected);

        // 4. Verify write-inhibit (we = 0) ignores clock edges completely.
        write_column(&mut sim, &tile, 1, 0b1111, false, 200);
        assert_eq!(
            read_screen(&sim, disp),
            expected,
            "we=0 write-inhibit failed on col 1"
        );

        println!(
            "BarrelDisplay(4x4) mc-tick PASS: random-access writes, 1->0/0->1 overwrites, we=0 inhibit verified; max write latency = {max_write_gt} gt"
        );
    }

    #[test]
    fn barrel_display_16x16_physical_mc_tick() {
        let t0 = Instant::now();
        let disp = BarrelDisplay::new(16, 16);
        let tile = disp.tile().unwrap();
        let mut sim = simulate(&tile.build, 400).expect("simulate 16x16 BarrelDisplay");

        assert_eq!(
            read_screen(&sim, disp),
            vec![0u64; 16],
            "initial 16x16 screen must be dark"
        );

        // Write a full 16x16 pattern in scrambled non-sequential column order (exercises both
        // lower and upper collector segments since cols = 16 -> addr_bits = 4 -> 9 rails!).
        let mut expected = vec![0u64; 16];
        let order = [15, 0, 8, 7, 12, 3, 14, 1, 10, 5, 13, 2, 9, 6, 11, 4];
        let mut max_write_gt = 0u64;
        for &col in &order {
            // Mix diagonal, checkerboard, and bit-shifted patterns so every neighbor differs.
            let val = (((0xA55Au64.rotate_left(col as u32)) ^ (1u64 << col)) & 0xFFFF) as u64;
            let gt = write_column(&mut sim, &tile, col, val, true, 400);
            max_write_gt = max_write_gt.max(gt);
            expected[col] = val;
            assert_eq!(
                read_screen(&sim, disp),
                expected,
                "16x16 mismatch after writing col {col} = {val:#06x}"
            );
        }

        // Overwrite two interior columns (even col 8 and odd col 9) with bitwise complements
        // (every single bit flips 1->0 or 0->1) and prove all 14 other columns stay identical!
        for col in [8usize, 9] {
            let flipped = (!expected[col]) & 0xFFFF;
            let gt = write_column(&mut sim, &tile, col, flipped, true, 400);
            max_write_gt = max_write_gt.max(gt);
            expected[col] = flipped;
            assert_eq!(
                read_screen(&sim, disp),
                expected,
                "16x16 complement overwrite failed on col {col}"
            );
        }

        // Write-inhibit check (we = 0) on col 15.
        write_column(&mut sim, &tile, 15, 0xFFFF, false, 400);
        assert_eq!(read_screen(&sim, disp), expected, "16x16 we=0 inhibit failed");

        let elapsed = t0.elapsed().as_secs_f64();
        println!(
            "BarrelDisplay(16x16) mc-tick PASS in {elapsed:.2}s: all 16 random-access columns + complement overwrites + we=0 verified; max write latency = {max_write_gt} gt"
        );
    }

    #[test]
    fn barrel_display_5x5_odd_width_mc_tick() {
        let disp = BarrelDisplay::new(5, 5);
        let tile = disp.build().unwrap().tile().unwrap();
        assert_crosstalk_drc("BarrelDisplay(5x5)", &tile);
        let mut sim = simulate(&tile.build, 250).expect("simulate 5x5 BarrelDisplay");
        assert_eq!(read_screen(&sim, disp), vec![0u64; 5]);

        let mut expected = vec![0u64; 5];
        for &(col, val) in &[(4usize, 0b10101u64), (2, 0b01010), (0, 0b11001), (3, 0b00110), (1, 0b11111)] {
            write_column(&mut sim, &tile, col, val, true, 250);
            expected[col] = val;
            assert_eq!(read_screen(&sim, disp), expected, "5x5 mismatch on col {col}");
        }
        // Overwrite last odd-width column (col 4) to its complement.
        write_column(&mut sim, &tile, 4, 0b01010, true, 250);
        expected[4] = 0b01010;
        assert_eq!(read_screen(&sim, disp), expected, "5x5 overwrite on col 4 failed");
        println!("BarrelDisplay(5x5) odd-width mc-tick PASS");
    }

    #[test]
    fn barrel_display_64x64_physical_mc_tick() {
        let t0 = Instant::now();
        let disp = BarrelDisplay::new(64, 64);
        let tile = disp.tile().unwrap();
        let mut sim = simulate(&tile.build, 600).expect("simulate 64x64 BarrelDisplay");

        assert_eq!(
            read_screen(&sim, disp),
            vec![0u64; 64],
            "initial 64x64 screen must be dark"
        );

        // Random-access writes spanning all 6 address bits (edges, odd/even, upper/lower halves).
        let mut expected = vec![0u64; 64];
        let test_writes: [(usize, u64); 6] = [
            (63, 0xAAAA_5555_F0F0_0F0F),
            (0, 0x8000_0000_0000_0001),
            (32, 0x1234_5678_9ABC_DEF0),
            (31, 0xDEAD_BEEF_CAFE_BABE),
            (1, 0x0F0F_F0F0_5555_AAAA),
            (62, 0xFFFF_0000_FFFF_0000),
        ];
        let mut min_write_gt = u64::MAX;
        let mut max_write_gt = 0u64;
        for (col, val) in test_writes {
            let gt = write_column(&mut sim, &tile, col, val, true, 600);
            min_write_gt = min_write_gt.min(gt);
            max_write_gt = max_write_gt.max(gt);
            expected[col] = val;
            assert_eq!(
                read_screen(&sim, disp),
                expected,
                "64x64 mismatch after writing col {col} = {val:#018x}"
            );
        }

        // Complement overwrites on col 32 (even) and col 63 (odd, furthest corner) proving
        // 1->0 and 0->1 flips disturb zero of the other 63 columns (all 16,384 lamps checked!).
        for col in [32usize, 63] {
            let flipped = !expected[col];
            let gt = write_column(&mut sim, &tile, col, flipped, true, 600);
            min_write_gt = min_write_gt.min(gt);
            max_write_gt = max_write_gt.max(gt);
            expected[col] = flipped;
            assert_eq!(
                read_screen(&sim, disp),
                expected,
                "64x64 complement overwrite failed on col {col}"
            );
        }

        // Verify we = 0 write-inhibit leaves all 16,384 lamps untouched.
        write_column(&mut sim, &tile, 0, 0xFFFF_FFFF_FFFF_FFFF, false, 600);
        assert_eq!(read_screen(&sim, disp), expected, "64x64 we=0 inhibit failed");

        let elapsed = t0.elapsed().as_secs_f64();
        println!(
            "BarrelDisplay(64x64) FULL 16,384-lamp mc-tick PASS in {elapsed:.2}s: write latency = {min_write_gt}..={max_write_gt} gt"
        );
    }
}
