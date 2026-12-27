//! Isolated signal paths, followed by shared-decoder production probes.
use super::{BuiltTile, Rig, FULL_SCREEN};

// Isolate the four proposed through paths from the XY selection logic.
// Each lever drives just its own observer chain. Other decks use that
// same Z plane as a tunnel, including the observer under some levers.
#[test]
fn parity_tunnels() {
    let mut t = BuiltTile {
        name: "parity_tunnels".into(),
        dims: (8, 9, 35),
        ..Default::default()
    };
    for x in 0..8 {
        for y in 0..8 {
            let deck = x % 2 + 2 * (y % 2);
            let z = -4 - 10 * deck;
            t.blocks.insert(
                (x, y, 0),
                "minecraft:waxed_copper_bulb[lit=false,powered=false]".into(),
            );
            for k in z + 1..0 {
                t.blocks.insert(
                    (x, y, k),
                    "minecraft:observer[facing=north,powered=false]".into(),
                );
            }
            t.blocks
                .insert((x, y, z), nucleation_hdl::pla::LEVER_OFF.into());
            t.inputs.insert(format!("{x},{y}"), vec![(x, y, z)]);
        }
    }
    for pins in t.inputs.values() {
        let (x, y, z) = pins[0];
        t.blocks
            .entry((x, y - 1, z))
            .or_insert_with(|| "minecraft:glass".into());
    }
    let mut r = Rig::new(t);
    for x in 0..8 {
        for y in 0..8 {
            for state in [1, 0] {
                let key = format!("{x},{y}");
                r.drive(&key, state);
                let delay = 2 * (3 + 10 * (x % 2 + 2 * (y % 2)));
                for tick in 1..=72 {
                    r.run(1);
                    for u in 0..8 {
                        for v in 0..8 {
                            let on = (x, y) == (u, v) && (tick >= delay) == (state == 1);
                            assert_eq!(
                                r.read((u, v, 0)),
                                (on, on),
                                "drive {x},{y}={state}, tick {tick}, read {u},{v}"
                            );
                        }
                    }
                }
            }
        }
    }
}

// Four columns repeat as dust, comparator, comparator, dust.
// Both outputs in each pair are normally powered. Pulsing the side
// of the subtractor selects the dust output by driving the line to 0.
// Strong power through stone overrides the composter, sending 15
// instead of 8 and cutting off the other output.
fn analog_panel(n: i32) -> BuiltTile {
    assert!(n > 0 && n % 4 == 0);
    use nucleation_hdl::pla::{repeater, DUST, LEVER_OFF};
    const CMP: &str = "minecraft:comparator[facing=north,mode=compare,powered=false]";
    const EIGHT: &str = "minecraft:composter[level=8]";
    let mut t = BuiltTile {
        name: "analog_rows".into(),
        dims: (n, n + 1, 35),
        ..Default::default()
    };
    let mut put = |p, s: String| assert_eq!(t.blocks.insert(p, s), None, "overlap at {p:?}");
    for y in 0..n {
        let front = -18 * (y % 2);
        for x in 0..n {
            // Compensate for the ordered simulator placement pulses.
            let lit = y % 2 == 0 || x % 4 != 1;
            put(
                (x, y, 0),
                format!("minecraft:waxed_copper_bulb[lit={lit},powered=false]"),
            );
            for z in front..0 {
                put(
                    (x, y, z),
                    "minecraft:observer[facing=north,powered=false]".into(),
                );
            }
        }
        for x in (0..n).filter(|x| matches!(x % 4, 0 | 3)) {
            let d = if x % 4 == 0 { 1 } else { -1 };
            let select = front - if d == 1 { 2 } else { 5 };
            let encode = select - 9;
            for u in [x, x + d] {
                for z in select + 1..front {
                    put((u, y, z), repeater("north"));
                }
            }
            put((x, y, select), DUST.into());
            put((x + d, y, select), CMP.into());
            put(
                (x + d, y, select - 1),
                if d < 0 {
                    "minecraft:composter[level=2]"
                } else {
                    EIGHT
                }
                .into(),
            );
            // The reflected pair borders the next pair's comparator.
            // Subtract 7 (8 minus one dust step) before the boundary.
            // Its 0/1/8 levels can never suppress an idle neighbor at 8.
            if d < 0 {
                put((x + d, y, front - 7), DUST.into());
                put((x + d, y, front - 8), DUST.into());
                put((x + d, y, front - 9), CMP.into());
                put((x + d, y, front - 10), EIGHT.into());
            }
            for z in encode + 1..select {
                put(
                    (x, y, z),
                    if d < 0 && z == front - 7 {
                        "minecraft:comparator[facing=north,mode=subtract,powered=false]"
                    } else {
                        CMP
                    }
                    .into(),
                );
            }
            put(
                (x, y, encode),
                "minecraft:comparator[facing=north,mode=subtract,powered=false]".into(),
            );
            put((x, y, encode - 1), "minecraft:stone".into());
            put((x, y, encode - 2), EIGHT.into());
            for (i, z) in [(x, encode), (x + d, encode - 1)] {
                put(
                    (x + d, y, z),
                    repeater(if d == 1 { "east" } else { "west" }),
                );
                let p = (x + 2 * d, y, z);
                put(p, LEVER_OFF.into());
                t.inputs.insert(format!("{i},{y}"), vec![p]);
            }
        }
    }
    for (x, y, z) in t.blocks.keys().copied().collect::<Vec<_>>() {
        if z < -18 * (y % 2) {
            t.blocks
                .entry((x, y - 1, z))
                .or_insert_with(|| "minecraft:glass".into());
        }
    }
    t
}

fn delay(x: usize, y: usize) -> u64 {
    [26, 28, 34, 32][x % 4] + 32 * (y as u64 % 2)
}

#[test]
fn analog_rows() {
    let mut r = Rig::new(analog_panel(8));
    let mut on = [[false; 8]; 8];
    for _ in 0..2 {
        for row in 0..8 {
            for col in 0..8 {
                let key = format!("{col},{row}");
                r.drive(&key, 1);
                for tick in 1..=72 {
                    if tick == 5 {
                        r.drive(&key, 0);
                    }
                    r.run(1);
                    if tick == delay(col, row) {
                        on[row][col] ^= true;
                    }
                    for (v, rv) in on.iter().enumerate() {
                        for (u, &p) in rv.iter().enumerate() {
                            assert_eq!(
                                r.read((u as i32, v as i32, 0)),
                                (p, p),
                                "at {key} tick {tick} -> {u},{v}"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn analog_full() {
    let _guard = FULL_SCREEN.lock().unwrap_or_else(|e| e.into_inner());
    let t = analog_panel(128);
    assert_eq!(t.blocks.len(), 472_640);
    assert_eq!(t.inputs.len(), 128 * 128);
    for (&(x, y, z), state) in &t.blocks {
        assert!((0..128).contains(&x) && (-1..128).contains(&y) && (-34..=0).contains(&z));
        assert_eq!(state.starts_with("minecraft:waxed_copper_bulb["), z == 0);
    }
    let mut r = Rig::new(t);
    for y in 0..128 {
        for x in 0..128 {
            let key = format!("{x},{y}");
            let delay = delay(x as usize, y as usize);
            r.drive(&key, 1);
            r.run(4);
            r.drive(&key, 0);
            r.run(delay - 5);
            assert_eq!(r.read((x, y, 0)), (false, false), "early {key}");
            r.run(1);
            assert_eq!(r.read((x, y, 0)), (true, true), "late {key}");
            r.run(72 - delay);
        }
        for v in 0..128 {
            for u in 0..128 {
                assert_eq!(r.read((u, v, 0)), (v <= y, v <= y), "row {y} at {u},{v}");
            }
        }
        if y % 8 == 7 {
            eprintln!("verified {} rows", y + 1);
        }
    }
}

// Each row pair and four-column group shares a pulse bus. Keep the
// shadow register, its side lock and the observer tap on distinct cells.
#[test]
fn memory_banks() {
    let t = astra_gpu::build_display(8, 8);
    assert_eq!(t.inputs.len(), 5);
    assert_eq!(
        t.blocks
            .values()
            .filter(|s| s.starts_with("minecraft:lever["))
            .count(),
        17
    );
    for z in (0..8).map(|bank| -86 - 8 * bank) {
        for x in [0, 4] {
            for y in [1, 3, 5, 7] {
                for (p, block) in [
                    ((x + 1, y, z), "repeater[facing=west"),
                    ((x + 2, y, z), "repeater[facing=north"),
                    ((x + 2, y, z + 2), "repeater[facing=north"),
                    ((x + 2, y - 1, z + 2), "observer[facing=up"),
                ] {
                    assert!(
                        t.blocks[&p].starts_with(&format!("minecraft:{block}")),
                        "{p:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn analog_parallel_pulses() {
    let mut r = Rig::new(analog_panel(8));
    for pass in 0..4 {
        for state in [1, 0] {
            for y in 0..8 {
                for x in (pass % 2..8).step_by(2) {
                    r.drive(&format!("{x},{y}"), state);
                }
            }
            r.run(if state == 1 { 4 } else { 68 });
        }
        for y in 0..8 {
            for x in 0..8 {
                let on = (pass >= x % 2) && pass < 2 + x % 2;
                assert_eq!(r.read((x, y, 0)), (on, on), "pass {pass} at {x},{y}");
            }
        }
    }
}

#[test]
fn shared_decoder_repeated_writes() {
    let mut r = Rig::new(astra_gpu::build_display(16, 16));
    let mut frame = [[false; 16]; 16];
    for value in [true, true, false, true] {
        r.drive("color", u32::from(value));
        for y in 0..16 {
            r.drive("py", y as u32);
            for x in 0..16 {
                r.drive("px", x as u32);
                r.run(200);
                r.drive("plot_strobe", 1);
                r.run(200);
                r.drive("plot_strobe", 0);
                r.run(200);
                frame[y][x] = value;
                for (j, row) in frame.iter().enumerate() {
                    for (i, &v) in row.iter().enumerate() {
                        assert_eq!(
                            r.read((i as i32, j as i32, 0)),
                            (v, v),
                            "write {value} to {x},{y}, read {i},{j}"
                        );
                    }
                }
            }
        }
    }
    // Standalone clear overrides high data. Repeating with data low
    // must not toggle any of the bulbs back on.
    for color in [1, 0] {
        r.drive("color", color);
        r.run(200);
        r.drive("clear_strobe", 1);
        r.run(200);
        r.drive("clear_strobe", 0);
        r.run(400);
        for y in 0..16 {
            for x in 0..16 {
                assert_eq!(
                    r.read((x, y, 0)),
                    (false, false),
                    "clear {color} at {x},{y}"
                );
            }
        }
    }
}

#[test]
fn partial_row_pair_and_column_group() {
    for (width, height) in [(1, 1), (7, 3), (3, 9)] {
        let t = astra_gpu::build_display(width, height);
        super::check_face(&t, width, height);
        let mut r = Rig::new(t);
        r.drive("color", 1);
        for (x, y) in [
            (width, height - 1),
            (width - 1, height),
            (width - 1, height - 1),
        ] {
            r.drive("px", x as u32);
            r.drive("py", y as u32);
            r.run(200);
            r.drive("plot_strobe", 1);
            r.run(200);
            r.drive("plot_strobe", 0);
            r.run(400);
            for j in 0..height {
                for i in 0..width {
                    let expected = (i, j) == (x, y);
                    assert_eq!(
                        r.read(astra_gpu::bulb(i, j)),
                        (expected, expected),
                        "write {x},{y}, read {i},{j}"
                    );
                }
            }
        }
    }
}
