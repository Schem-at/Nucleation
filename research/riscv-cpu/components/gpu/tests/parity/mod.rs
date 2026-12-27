//! Electrical probes with individual lever inputs. Neither layout
//! includes a row decoder, write latch or connection to the MMIO bus.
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

// Superimpose the nearest 4×4 latch bank on an 8×8 front. Check
// physical occupancy separately from propagation in isolated pipes.
#[test]
fn nearest_deck_conflicts() {
    let t = astra_gpu::build_display(4, 4);
    for x in 0..4 {
        for y in 0..4 {
            let h = 8 + 2 * y;
            let bank = 8 * (1 - x % 2);
            let lock = &t.blocks[&(2 * x + 1, h, bank)];
            assert!(lock.starts_with("minecraft:repeater[") && lock.contains("facing=east"));
            let tap = &t.blocks[&(2 * x, h - 1, bank + 1)];
            assert!(tap.starts_with("minecraft:observer[facing=up"));
            let crossing = &t.blocks[&(2 * x + 1, h, 4)];
            assert!(
                crossing.starts_with("minecraft:repeater[")
                    || crossing.starts_with("minecraft:redstone_wire[")
            );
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
