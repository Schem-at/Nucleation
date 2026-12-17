//! Physical `mc-tick` verification and crosstalk DRC for the procedural 32-bit RV32M multiplier.
pub use nucleation_hdl::{components, hardware, pla, HdlError};

#[path = "../src/hardware/mul32.rs"]
mod mul32;

use mul32::Mul32;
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
    )
}

#[test]
fn mul32_geometry_ports_and_crosstalk_drc() {
    let hw = Mul32::new().build().expect("build Mul32 hardware");
    let tile = hw.tile().expect("generate and check Mul32 tile");

    let blocks = tile.build.cells.len();
    let ((x0, y0, z0), (x1, y1, z1)) = tile.build.bounds();
    let (dx, dy, dz) = (x1 - x0 + 1, y1 - y0 + 1, z1 - z0 + 1);
    let vol = i64::from(dx) * i64::from(dy) * i64::from(dz);
    println!("Mul32 geometry: blocks={blocks}, bounds=({x0}..={x1}, {y0}..={y1}, {z0}..={z1}), dims={dx}x{dy}x{dz}, vol={vol}");

    // 1. Verify exact 2-block Y pitch on all buses.
    assert_eq!(tile.inputs["a"].len(), 32);
    assert_eq!(tile.inputs["b"].len(), 32);
    assert_eq!(tile.inputs["en"].len(), 1);
    assert_eq!(tile.outputs["y"].len(), 32);
    assert_eq!(tile.inputs["en"][0].1, 0, "en[0] must sit at y = 0");
    for bit in 0..32 {
        let want_y = 2 * bit as i32;
        assert_eq!(tile.inputs["a"][bit].1, want_y, "a[{bit}] y mismatch");
        assert_eq!(tile.inputs["b"][bit].1, want_y, "b[{bit}] y mismatch");
        assert_eq!(tile.outputs["y"][bit].1, want_y, "y[{bit}] y mismatch");
    }

    // Print block count breakdown by X range.
    for (name, lo, hi) in [
        ("inputs+Booth PPG (x<=30)", -10, 30),
        ("Funnel PPG->S1 (31..35)", 31, 35),
        ("Stage 1 (36..59)", 36, 59),
        ("Funnel 1->2 (60..64)", 60, 64),
        ("Stage 2 (65..88)", 65, 88),
        ("Funnel 2->3 (89..93)", 89, 93),
        ("Stage 3 (94..117)", 94, 117),
        ("Final CPA + en (118..)", 118, 999),
    ] {
        let cnt = tile
            .build
            .cells
            .keys()
            .filter(|&&(x, _, _)| x >= lo && x <= hi)
            .count();
        println!("  section {name:26}: {cnt:6} blocks");
    }
    // 3. Exhaustive horizontal + diagonal dust crosstalk DRC check.
    let cells = &tile.build.cells;
    let labels = &tile.build.labels;
    let mut dust_count = 0usize;
    let mut violations = Vec::new();
    let mut by_net: BTreeMap<&str, usize> = BTreeMap::new();

    for (&(x, y, z), state) in cells {
        if state.starts_with("minecraft:redstone_wall_torch") {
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

            // Diagonal upward adjacency (dy = +1): connects unless cut by an opaque solid block at (x, y+1, z).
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
        "Mul32 DRC: checked {dust_count} dust blocks across {} nets, {} violations",
        by_net.len(),
        violations.len()
    );
    if !violations.is_empty() {
        let mut by_x: BTreeMap<(i32, &str), usize> = BTreeMap::new();
        for v in &violations {
            let kind = if v.starts_with("horizontal") { "H" } else if v.starts_with("diagonal") { "D" } else { "O" };
            let x_val = v.split('(').nth(1).and_then(|s| s.split(',').next()).and_then(|s| s.parse::<i32>().ok()).unwrap_or(-999);
            *by_x.entry((x_val, kind)).or_insert(0) += 1;
        }
        for ((xv, kind), cnt) in &by_x {
            eprintln!("  DRC summary x={xv:4} kind={kind}: {cnt}");
        }
        for v in violations.iter().take(15) {
            eprintln!("  DRC VIOLATION: {v}");
        }
        panic!(
            "Mul32 failed dust crosstalk DRC with {} violations",
            violations.len()
        );
    }
    assert!(blocks < 90_000, "block count {blocks} exceeded 90k target");

    // 4. Verify logical Component model on representative vectors.
    let mut sim = hw.simulator().expect("logical simulator");
    for (en, a, b) in [
        (0u64, 0xFFFF_FFFFu64, 0xFFFF_FFFFu64),
        (1, 0, 0),
        (1, 0xFFFF, 0xFFFF),
        (1, (-3072i32 as u32) as u64, (-3072i32 as u32) as u64),
        (1, 0x1234_5678, 0x9ABC_DEF1),
        (1, 0x8000_0000, 0x7FFF_FFFF),
    ] {
        sim.drive("en", en).unwrap();
        sim.drive("a", a).unwrap();
        sim.drive("b", b).unwrap();
        let want = if en == 0 {
            0
        } else {
            ((a as u32).wrapping_mul(b as u32)) as u64
        };
        assert_eq!(sim.read("y").unwrap(), want, "logical en={en} a={a:#x} b={b:#x}");
    }
}

#[cfg(feature = "mc-tick")]
#[test]
fn mul32_physical_mc_tick() {
    use nucleation_hdl::verify::{simulate, Sim};
    use std::time::Instant;

    let t0 = Instant::now();
    let tile = Mul32::new()
        .build()
        .expect("build Mul32")
        .tile()
        .expect("generate Mul32 tile");
    let gen_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let blocks = tile.build.cells.len();
    let ((x0, y0, z0), (x1, y1, z1)) = tile.build.bounds();
    let (dx, dy, dz) = (x1 - x0 + 1, y1 - y0 + 1, z1 - z0 + 1);
    let vol = i64::from(dx) * i64::from(dy) * i64::from(dz);
    println!(
        "Mul32 tile built in {gen_ms:.1} ms: blocks={blocks}, bbox=({x0}..={x1}, {y0}..={y1}, {z0}..={z1}), dims={dx}x{dy}x{dz}, vol={vol}"
    );
    assert!(blocks < 90_000, "block count {blocks} >= 90,000");

    let t_sim = Instant::now();
    let mut sim = simulate(&tile.build, 1000).expect("initial simulate");
    sim.sim.discard_recording();
    println!(
        "mc-tick world initialized in {:.2}s",
        t_sim.elapsed().as_secs_f64()
    );

    let drive = |sim: &mut Sim, name: &str, value: u64| {
        for (bit, &(x, y, z)) in tile.inputs[name].iter().enumerate() {
            if sim.powered(x, y, z).unwrap() != ((value >> bit) & 1 != 0) {
                sim.use_block(x, y, z);
            }
        }
    };

    let read_y = |sim: &Sim| -> u32 {
        let mut got = 0u32;
        for (bit, &(x, y, z)) in tile.outputs["y"].iter().enumerate() {
            let ss = sim.power(x, y, z);
            assert!(
                matches!(ss, 0 | 15),
                "output bit {bit} had non-digital power {ss}"
            );
            got |= u32::from(ss > 0) << bit;
        }
        got
    };

    let vectors: Vec<(&str, u64, u32, u32)> = vec![
        ("en=0 max*max (gated off)", 0, 0xFFFF_FFFF, 0xFFFF_FFFF),
        ("0 * 0", 1, 0, 0),
        ("1 * 1", 1, 1, 1),
        ("-1 * 1", 1, 0xFFFF_FFFF, 1),
        ("-1 * -1", 1, 0xFFFF_FFFF, 0xFFFF_FFFF),
        ("0xFFFF * 0xFFFF", 1, 0x0000_FFFF, 0x0000_FFFF),
        ("0x10000 * 0x10000 (mod 2^32)", 1, 0x0001_0000, 0x0001_0000),
        ("Q12 Mandelbrot (-3072)*(-3072)", 1, (-3072i32) as u32, (-3072i32) as u32),
        ("Q12 Mandelbrot (-3072)*(+2048)", 1, (-3072i32) as u32, 2048),
        ("Q12 Mandelbrot (+6144)*(-4096)", 1, 6144, (-4096i32) as u32),
        ("0x12345678 * 0x9ABCDEF1", 1, 0x1234_5678, 0x9ABC_DEF1),
        ("MAX_I32 * MAX_I32", 1, 0x7FFF_FFFF, 0x7FFF_FFFF),
        ("MIN_I32 * MAX_I32", 1, 0x8000_0000, 0x7FFF_FFFF),
        ("MIN_I32 * MIN_I32", 1, 0x8000_0000, 0x8000_0000),
        ("MIN_I32 * -1", 1, 0x8000_0000, 0xFFFF_FFFF),
        ("0xAAAAAAAA * 0x55555555", 1, 0xAAAA_AAAA, 0x5555_5555),
        ("0x55555555 * 0xAAAAAAAA", 1, 0x5555_5555, 0xAAAA_AAAA),
        ("0xDEADBEEF * 0xCAFEBABE", 1, 0xDEAD_BEEF, 0xCAFE_BABE),
        ("0xFFFFFFFF * 0x80000001 (carry stress)", 1, 0xFFFF_FFFF, 0x8000_0001),
        ("1 * 0x80000000 (Booth g15 -2x)", 1, 1, 0x8000_0000),
        ("3 * 0xC0000000 (Booth g15 -1x carry31)", 1, 3, 0xC000_0000),
        ("0xFFFFFFFF * 0x40000000 (Booth g15 +1x)", 1, 0xFFFF_FFFF, 0x4000_0000),
        ("en=0 mid-run gating", 0, 0x1234_5678, 0x9ABC_DEF1),
        ("en=1 re-enable", 1, 0x1234_5678, 0x9ABC_DEF1),
    ];

    let mut worst_gt = 0u64;
    let mut worst_name = "";
    for (label, en, a, b) in &vectors {
        drive(&mut sim, "en", *en);
        drive(&mut sim, "a", u64::from(*a));
        drive(&mut sim, "b", u64::from(*b));
        let before = sim.sim.tick_count();
        assert!(
            sim.settle(600),
            "Mul32 failed to settle within 600 gt on {label} (en={en}, a={a:#010x}, b={b:#010x})"
        );
        let elapsed = sim.sim.tick_count() - before;
        let got = read_y(&sim);
        let want = if *en == 0 { 0 } else { a.wrapping_mul(*b) };
        println!(
            "  {label:40} en={en} a={a:#010x} b={b:#010x} => got={got:#010x} want={want:#010x} ({elapsed} gt)"
        );
        assert_eq!(
            got, want,
            "MISMATCH on {label}: en={en} a={a:#010x} b={b:#010x} got={got:#010x} want={want:#010x}"
        );
        if elapsed > worst_gt {
            worst_gt = elapsed;
            worst_name = label;
        }
    }

    println!(
        "PASS: {} vectors verified in mc-tick! blocks={blocks}, dims={dx}x{dy}x{dz}, worst_settle={worst_gt} gt ({worst_name})",
        vectors.len()
    );
    assert!(
        worst_gt < 180,
        "worst settling time {worst_gt} gt ({worst_name}) exceeded 180 gt target"
    );
}
