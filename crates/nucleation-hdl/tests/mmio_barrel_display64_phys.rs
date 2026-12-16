//! Physical `mc-tick` verification, exhaustive horizontal + diagonal dust crosstalk DRC,
//! geometry comparison vs [`MmioDisplay64`], and full 64×64 random-access 2-word column
//! write & overwrite tests for [`MmioBarrelDisplay64`] around [`BarrelDisplay::new(64, 64)`]
//! (128 × 128 = 16,384 redstone lamps).
#![warn(missing_docs)]

pub use nucleation_hdl::{components, hardware, pla, routing, HdlError, Tile};

#[path = "../src/hardware/mmio_barrel_display64.rs"]
mod mmio_barrel_display64;

use mmio_barrel_display64::{MmioBarrelDisplay64, FACE_Z, X_IN};
use nucleation_hdl::hardware::{BarrelDisplay, MmioDisplay64, Point};
use std::collections::{BTreeMap, BTreeSet};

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

#[test]
fn mmio_barrel_display64_geometry_ports_and_crosstalk_drc() {
    let disp = MmioBarrelDisplay64::new();
    let tile = disp.tile().expect("generate MmioBarrelDisplay64 tile");
    let blocks = tile.build.cells.len();
    let ((x0, y0, z0), (x1, y1, z1)) = tile.build.bounds();
    let (dx, dy, dz) = (x1 - x0 + 1, y1 - y0 + 1, z1 - z0 + 1);

    let shift_mmio = MmioDisplay64::new().tile().expect("generate MmioDisplay64");
    let ((mx0, my0, mz0), (mx1, my1, mz1)) = shift_mmio.build.bounds();
    let (mdx, mdy, mdz) = (mx1 - mx0 + 1, my1 - my0 + 1, mz1 - mz0 + 1);
    let mblocks = shift_mmio.build.cells.len();

    println!("=== 64x64 2-Word MMIO Display Comparison ===");
    println!(
        "  MmioBarrelDisplay64 [random-access]: dims={dx}x{dy}x{dz}, bounds=({x0}..={x1}, {y0}..={y1}, {z0}..={z1}), blocks={blocks}"
    );
    println!(
        "  MmioDisplay64       [shift-only]   : dims={mdx}x{mdy}x{mdz}, bounds=({mx0}..={mx1}, {my0}..={my1}, {mz0}..={mz1}), blocks={mblocks}"
    );
    assert!(
        dx < mdx && dz < mdz,
        "MmioBarrelDisplay64 ({dx}x{dy}x{dz}) should be strictly smaller in X and Z than MmioDisplay64 ({mdx}x{mdy}x{mdz})"
    );
    assert_eq!(
        z1, FACE_Z,
        "no wrapper block may protrude in front of the lamp face at z = {FACE_Z}"
    );

    // 1. Verify exact CPU-facing port shapes and 2-block Y pitch on wdata[32].
    assert_eq!(tile.inputs["wdata"].len(), 32);
    assert_eq!(tile.inputs["col_addr"].len(), 6);
    assert_eq!(tile.inputs["we_lo"].len(), 1);
    assert_eq!(tile.inputs["we_hi"].len(), 1);
    assert_eq!(tile.inputs["clk"].len(), 1);
    for (bit, &p) in tile.inputs["wdata"].iter().enumerate() {
        assert_eq!(p.0, X_IN, "wdata[{bit}] X coordinate mismatch");
        assert_eq!(p.1, 2 * bit as i32, "wdata[{bit}] must sit at y = 2*bit");
    }
    for col in 0..64 {
        assert_eq!(tile.outputs[&format!("dark{col}")].len(), 64);
    }

    // 2. Verify all 64x64 pixel lamp positions match BarrelDisplay::pixel and are unobstructed.
    let raw_disp = BarrelDisplay::new(64, 64);
    for col in 0..64 {
        for row in 0..64 {
            let pts = disp.pixel(col, row).expect("valid pixel");
            assert_eq!(Some(pts), raw_disp.pixel(col, row));
            for (lx, ly, lz) in pts {
                assert_eq!(lz, FACE_Z);
                assert_eq!(
                    tile.build.cells.get(&(lx, ly, lz)).map(String::as_str),
                    Some("minecraft:redstone_lamp[lit=false]")
                );
                assert!(
                    !tile.build.cells.contains_key(&(lx, ly, lz + 1)),
                    "lamp face obstructed at ({lx},{ly},{})",
                    lz + 1
                );
            }
        }
    }
    assert_eq!(disp.pixel(64, 0), None);
    assert_eq!(disp.pixel(0, 64), None);

    // 3. Exhaustive horizontal + diagonal dust crosstalk DRC + torch upward bleed check.
    //    Allowed wrapper <-> unlabeled Memory child handoffs are strictly the holding-register
    //    input contacts at X_HOLD - 5 = -83, Z_HOLD = 9:
    //      hold.data[0..32]: (-83, 2*b, 9) <-> (-82, 2*b, 9)
    //      hold.clk:         (-83, -15, 12) <-> (-83, -15, 11)
    //      hold.enable:      (-83, -15, 15) <-> (-82, -15, 15)
    let mut allowed_child_handoffs: BTreeSet<(Point, Point)> = BTreeSet::new();
    for bit in 0..32i32 {
        let a = (-83, 2 * bit, 9);
        let b = (-82, 2 * bit, 9);
        allowed_child_handoffs.insert((a, b));
        allowed_child_handoffs.insert((b, a));
    }
    for (a, b) in [
        ((-83, -15, 12), (-83, -15, 11)),
        ((-83, -15, 15), (-82, -15, 15)),
    ] {
        allowed_child_handoffs.insert((a, b));
        allowed_child_handoffs.insert((b, a));
    }

    let cells = &tile.build.cells;
    let labels = &tile.build.labels;
    let mut checked_dust = 0usize;
    let mut nets: BTreeMap<&str, usize> = BTreeMap::new();
    let mut violations = Vec::new();

    for (&p @ (x, y, z), state) in cells {
        if state.starts_with("minecraft:redstone_wall_torch") && z != FACE_Z - 1 {
            let in_hold = (-83..=-78).contains(&x) && (7..=15).contains(&z) && y <= 62;
            if !in_hold {
                if let Some(above) = cells.get(&(x, y + 1, z)) {
                    if is_solid_opaque(above) {
                        violations.push(format!(
                            "torch upward bleed: solid {above} above wall torch at {p:?}"
                        ));
                    }
                }
            }
        }
        if !is_dust(state) {
            continue;
        }
        let Some(net) = labels.get(&p) else {
            let in_hold = (-83..=-78).contains(&x) && (7..=15).contains(&z) && y <= 62;
            if !in_hold {
                violations.push(format!("unlabeled dust outside hold_reg at {p:?}"));
            }
            continue;
        };
        checked_dust += 1;
        *nets.entry(net.as_str()).or_insert(0) += 1;

        for (dx_n, dz_n) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            // (a) Horizontal adjacency (dy = 0)
            let h = (x + dx_n, y, z + dz_n);
            if cells.get(&h).is_some_and(|s| is_dust(s)) {
                let other = labels.get(&h).map(String::as_str);
                if other != Some(net.as_str()) && !allowed_child_handoffs.contains(&(p, h)) {
                    violations.push(format!(
                        "horizontal dust crosstalk: {p:?}[{net}] <-> {h:?}[{}]",
                        other.unwrap_or("<child>")
                    ));
                }
            }

            // (b) Diagonal upward adjacency (dy = +1): connects unless cut by opaque solid at (x, y+1, z)
            let u = (x + dx_n, y + 1, z + dz_n);
            if cells.get(&u).is_some_and(|s| is_dust(s)) {
                let cut = cells.get(&(x, y + 1, z)).is_some_and(|s| is_solid_opaque(s));
                if !cut {
                    let other = labels.get(&u).map(String::as_str);
                    if other != Some(net.as_str()) && !allowed_child_handoffs.contains(&(p, u)) {
                        violations.push(format!(
                            "diagonal (+1) dust crosstalk: {p:?}[{net}] -> {u:?}[{}]",
                            other.unwrap_or("<child>")
                        ));
                    }
                }
            }

            // (c) Diagonal downward adjacency (dy = -1): connects unless cut by opaque solid at (x+dx, y, z+dz)
            let d = (x + dx_n, y - 1, z + dz_n);
            if cells.get(&d).is_some_and(|s| is_dust(s)) {
                let cut = cells
                    .get(&(x + dx_n, y, z + dz_n))
                    .is_some_and(|s| is_solid_opaque(s));
                if !cut {
                    let other = labels.get(&d).map(String::as_str);
                    if other != Some(net.as_str()) && !allowed_child_handoffs.contains(&(p, d)) {
                        violations.push(format!(
                            "diagonal (-1) dust crosstalk: {p:?}[{net}] -> {d:?}[{}]",
                            other.unwrap_or("<child>")
                        ));
                    }
                }
            }
        }
    }

    println!(
        "MmioBarrelDisplay64 crosstalk DRC: checked {checked_dust} labeled dust blocks across {} nets -> {} violations",
        nets.len(),
        violations.len()
    );
    for v in violations.iter().take(20) {
        eprintln!("  DRC VIOLATION: {v}");
    }
    assert!(
        violations.is_empty(),
        "DRC failed with {} unexpected crosstalk pairs",
        violations.len()
    );
}

#[cfg(feature = "mc-tick")]
mod phys {
    use super::*;
    use nucleation_hdl::verify::{simulate, Sim};
    use std::time::Instant;

    fn set_bus(sim: &mut Sim, pins: &[Point], val: u64) {
        for (bit, &(x, y, z)) in pins.iter().enumerate() {
            let want = ((val >> bit) & 1) != 0;
            let cur = sim.powered(x, y, z).unwrap_or(false);
            if cur != want {
                sim.use_block(x, y, z);
            }
        }
    }

    fn lamp_lit(sim: &Sim, (x, y, z): Point) -> bool {
        sim.block(x, y, z).contains("lit=true")
    }

    /// Read all 64×64 logical pixels (16,384 redstone lamps) and verify every 2×2 lamp group agrees.
    fn read_screen_64(sim: &Sim, disp: MmioBarrelDisplay64) -> [u64; 64] {
        let mut cols = [0u64; 64];
        for col in 0..64 {
            let mut col_bits = 0u64;
            for row in 0..64 {
                let pts = disp.pixel(col, row).unwrap();
                let states = [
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

    /// Pack `(top_word, bot_word)` into a 64-bit column (`bit 0` = row 0 top .. `bit 63` = row 63 bottom).
    fn pack_col(top: u32, bot: u32) -> u64 {
        (top as u64) | ((bot as u64) << 32)
    }

    /// Execute one clock cycle (`we_lo`, `we_hi`, `col_addr`, `wdata`) and return rising-edge settle latency.
    #[allow(clippy::too_many_arguments)]
    fn mmio_cycle(
        sim: &mut Sim,
        tile: &Tile,
        col_addr: usize,
        wdata: u32,
        we_lo: bool,
        we_hi: bool,
        settle_budget: u64,
    ) -> u64 {
        let wdata_pins = &tile.inputs["wdata"];
        let addr_pins = &tile.inputs["col_addr"];
        let we_lo_pin = &tile.inputs["we_lo"];
        let we_hi_pin = &tile.inputs["we_hi"];
        let clk_pin = &tile.inputs["clk"];

        set_bus(sim, clk_pin, 0);
        set_bus(sim, wdata_pins, wdata as u64);
        set_bus(sim, addr_pins, col_addr as u64);
        set_bus(sim, we_lo_pin, u64::from(we_lo));
        set_bus(sim, we_hi_pin, u64::from(we_hi));
        assert!(
            sim.settle(settle_budget),
            "setup did not settle within {settle_budget} gt"
        );

        let t_before = sim.sim.tick_count();
        set_bus(sim, clk_pin, 1);
        assert!(
            sim.settle(settle_budget),
            "clk rising cycle did not settle within {settle_budget} gt"
        );
        let write_gt = sim.sim.tick_count() - t_before;

        set_bus(sim, clk_pin, 0);
        assert!(
            sim.settle(settle_budget),
            "clk falling edge did not settle within {settle_budget} gt"
        );
        write_gt
    }

    /// Full 2-word random-access column write: cycle 1 (`we_lo = 1`) latches `top`,
    /// cycle 2 (`we_hi = 1`) writes `(top, bot)` to `col` in O(1).
    fn write_column_2word(
        sim: &mut Sim,
        tile: &Tile,
        col: usize,
        top: u32,
        bot: u32,
        settle_budget: u64,
    ) -> (u64, u64) {
        let lo_gt = mmio_cycle(sim, tile, col, top, true, false, settle_budget);
        let hi_gt = mmio_cycle(sim, tile, col, bot, false, true, settle_budget);
        (lo_gt, hi_gt)
    }

    #[test]
    fn mmio_barrel_display64_random_access_and_overwrites_mc_tick() {
        let t_start = Instant::now();
        let disp = MmioBarrelDisplay64::new();
        let tile = disp.tile().expect("generate MmioBarrelDisplay64 tile");
        let mut sim = simulate(&tile.build, 600).expect("simulate MmioBarrelDisplay64");

        // 1. Startup screen must settle completely dark (0 / 16,384 lamps lit).
        let mut expected = [0u64; 64];
        assert_eq!(
            read_screen_64(&sim, disp),
            expected,
            "initial 64x64 screen must be completely dark"
        );

        // 2. Write ALL 64 columns in a non-sequential bit-reversed/scrambled order using the
        //    2-word MMIO protocol, exercising every bit of `wdata[0..32]` in both `we_lo`
        //    (Bank T glow_riser_up) and `we_hi` (Bank B_UP glow_riser_up + Bank B_DN direct
        //    step & spirals), plus all 64 binary combinations of `col_addr[0..6]`.
        let mut max_lo_gt = 0u64;
        let mut max_hi_gt = 0u64;
        for step in 0..64usize {
            // Scrambled bijection over 0..64: (step * 29 + 17) & 63
            let col = (step * 29 + 17) & 63;
            let top = ((0xA55A_3C96u32).rotate_left((col as u32) * 3)) ^ (1u32 << (col & 31));
            let bot = ((0x0F0F_F0F0u32).rotate_right((col as u32) * 5))
                ^ (0x8000_0001u32.rotate_left((col as u32) & 15));

            let (lo_gt, hi_gt) = write_column_2word(&mut sim, &tile, col, top, bot, 600);
            max_lo_gt = max_lo_gt.max(lo_gt);
            max_hi_gt = max_hi_gt.max(hi_gt);
            expected[col] = pack_col(top, bot);

            // Spot-check every 8th column + key boundary columns along the way.
            if step % 8 == 7 || matches!(col, 0 | 1 | 31 | 32 | 62 | 63) {
                let got = read_screen_64(&sim, disp);
                assert_eq!(
                    got, expected,
                    "64x64 mismatch after step {step} writing col {col} (top={top:#010x}, bot={bot:#010x})"
                );
            }
        }
        assert_eq!(
            read_screen_64(&sim, disp),
            expected,
            "full 64-column random-access screen mismatch"
        );

        // 3. Random-access complement overwrites (`1->0` and `0->1` on all 64 rows simultaneously)
        //    on edges & interior even/odd columns, verifying ZERO disturbance to the other 63 cols.
        for &col in &[0usize, 31, 32, 63] {
            let flipped = !expected[col];
            let top = flipped as u32;
            let bot = (flipped >> 32) as u32;
            let (lo_gt, hi_gt) = write_column_2word(&mut sim, &tile, col, top, bot, 600);
            max_lo_gt = max_lo_gt.max(lo_gt);
            max_hi_gt = max_hi_gt.max(hi_gt);
            expected[col] = flipped;
            assert_eq!(
                read_screen_64(&sim, disp),
                expected,
                "complement overwrite failed on col {col}"
            );
        }

        // 4. Verify `we_lo`-only cycle updates the holding register WITHOUT touching the display,
        //    and a subsequent `we_hi`-only cycle commits the newly held `top` with new `bot`.
        let new_top = 0xDEAD_BEEFu32;
        let new_bot = 0xCAFE_BABEu32;
        mmio_cycle(&mut sim, &tile, 19, new_top, true, false, 600);
        assert_eq!(
            read_screen_64(&sim, disp),
            expected,
            "we_lo-only cycle must not disturb the display"
        );

        // Also verify write-inhibit (`we_lo = 0, we_hi = 0`) leaves both hold_reg & display intact.
        mmio_cycle(&mut sim, &tile, 19, 0xFFFF_FFFF, false, false, 600);
        assert_eq!(
            read_screen_64(&sim, disp),
            expected,
            "we_lo=0, we_hi=0 write-inhibit failed"
        );

        // Commit `new_top` (still held!) + `new_bot` into col 19.
        mmio_cycle(&mut sim, &tile, 19, new_bot, false, true, 600);
        expected[19] = pack_col(new_top, new_bot);
        assert_eq!(
            read_screen_64(&sim, disp),
            expected,
            "we_hi commit after hold+inhibit failed on col 19"
        );

        let lit_pixels: u32 = expected.iter().map(|c| c.count_ones()).sum();
        let elapsed = t_start.elapsed().as_secs_f64();
        println!(
            "MmioBarrelDisplay64 FULL 64x64 (16,384 lamps) mc-tick PASS in {elapsed:.2}s: 64 scrambled writes + 4 complement overwrites + hold/inhibit verified | lit={lit_pixels}/4096 ({} lamps) | max settle we_lo={max_lo_gt} gt, we_hi={max_hi_gt} gt",
            lit_pixels * 4
        );
    }
}
