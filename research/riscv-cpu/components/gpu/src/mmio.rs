use super::*;
/// Delay from rising clk to the panel's parallel data pins, in game ticks.
pub const ADDRESS_GT: u64 = 2434;
/// Delay from falling clk to the plot or clear input of the panel.
pub const STROBE_GT: u64 = 2064;
const WALL_X: i32 = 280;
const WALL_Z: i32 = -550;
fn place((x, y, z): Point) -> Point {
    (WALL_X + x, y, WALL_Z - z)
}
pub fn gpu_bulb(x: i32, y: i32) -> Point {
    place(bulb(x, y))
}
pub fn build_gpu_mmio_128x128() -> BuiltTile {
    let mut t = build_controller().folded();
    let mut screen = build_display_128x128();
    for (name, pins) in screen.inputs {
        let drivers = t.outputs.remove(&name).unwrap();
        assert_eq!(pins.len(), drivers.len());
        for (b, (p, (x, y, z))) in pins.into_iter().zip(drivers).enumerate() {
            // Measured excess delay in 2-gt repeater settings for this placement.
            // The integration test checks both sides of the common data edge.
            let mut trim = match name.as_str() {
                "px" => [0, 0, 1, 1, 1, 1, 3][b],
                "py" => [14, 15, 14, 12, 13, 11, 11][b],
                "color" => 6,
                _ => 0,
            };
            screen.blocks.remove(&p);
            let (tx, ty, tz) = place(p);
            let clear = name == "clear_strobe";
            let lane = if clear { WALL_X - 4 } else { tx };
            let floor = if clear { -8 } else { ty };
            assert!(x < lane, "{x} {y} {lane}");
            for i in x + 1..=lane {
                if i < lane && ((lane - i) % 12 == 1) {
                    t.rep((i, y, z), "west")
                } else {
                    t.wire((i, y, z))
                }
            }
            let mut j = z - 1;
            while j > -64 {
                if (z - j) % 12 == 1 {
                    t.rep((lane, y, j), "south")
                } else {
                    t.wire((lane, y, j))
                }
                j -= 1;
            }
            let mut level = y;
            while level > floor {
                t.rep((lane, level, j), "south");
                j -= 1;
                let step = 10.min(level - floor);
                for _ in 0..=step {
                    t.put((lane, level - 1, j), ROCK);
                    t.wire((lane, level, j));
                    j -= 1;
                    level -= 1;
                }
                level += 1;
            }
            // Keep clear below the X6 fanout until it has passed z = -30.
            if clear {
                for k in (WALL_Z + 29..=j).rev() {
                    if k != WALL_Z + 29 && (j - k) % 10 == 0 {
                        t.rep((lane, floor, k), "south")
                    } else {
                        t.wire((lane, floor, k))
                    }
                }
                for i in tx..lane {
                    if i == lane - 1 || i == tx + 1 {
                        t.rep((i, floor, WALL_Z + 29), "east")
                    } else {
                        t.wire((i, floor, WALL_Z + 29))
                    }
                }
                for k in 0..5 {
                    t.wire((tx, floor + 1 + k, WALL_Z + 28 - k))
                }
                j = WALL_Z + 23;
            }
            // Hold address and color through the previous strobe release.
            for k in (tz..=j).rev() {
                let data = matches!(name.as_str(), "px" | "py" | "color");
                if data && k < j - 2 && k > tz + 3 && k > j - 95 {
                    let d = 4 - trim.min(3);
                    trim -= 4 - d;
                    t.floor(
                        (tx, ty, k),
                        format!(
                            "minecraft:repeater[delay={d},facing=south,locked=false,powered=false]"
                        ),
                    );
                } else if k == tz || (j - k) % 10 == 0 {
                    t.rep((tx, ty, k), "south")
                } else {
                    t.wire((tx, ty, k))
                }
            }
        }
    }
    for (p, s) in screen.blocks {
        t.put(place(p), fold::mirrored(s, "north", "south"))
    }
    let gt = t.latency_gt;
    t.finish("gpu_mmio_128x128", gt)
}
