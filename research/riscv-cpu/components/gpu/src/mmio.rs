use super::*;
/// Present the request on low clock and sample at the following falling edge.
pub const HALF_GT: u64 = 200;
/// Allow this after polling idle before capturing the last pixel. MMIO can
/// keep running while the display pipeline drains.
pub const DISPLAY_DRAIN_GT: u64 = 320;

// The display faces east in the assembly. Its local +X maps to -Z.
// West-facing read pins and the register deck retain their coordinates.
fn on_gpu((x, y, z): Point) -> Point {
    (401 + z, 34 + y, -109 - x)
}
/// Position of a pixel in the integrated GPU. Row zero is at the bottom.
pub fn gpu_bulb(x: i32, y: i32) -> Point {
    on_gpu(bulb(x, y))
}
fn turn(s: String) -> String {
    if s.starts_with("minecraft:redstone_wire") {
        s
    } else {
        s.replace("north", "N")
            .replace("south", "S")
            .replace("west", "south")
            .replace("east", "north")
            .replace('N', "west")
            .replace('S', "east")
    }
}
impl BuiltTile {
    // Leave the rasterizer westward. Descend outside the register deck,
    // cross underneath and rise through an even number of inversions.
    // Clear drives both an edge detector and the address override, so
    // it needs a strongly powered terminal block in place of its lever.
    fn cable(
        &mut self,
        (x, mut y, z): Point,
        (u, v, w): Point,
        lane: i32,
        bend: Option<(i32, i32)>,
        bottom: i32,
        split: bool,
    ) {
        let mut path = Vec::new();
        for i in (lane..x).rev() {
            path.push((i, z, "east"));
        }
        let (a, b) = bend.unwrap_or((lane, w));
        if b < z {
            for j in (b..z).rev() {
                path.push((lane, j, "south"));
            }
        } else {
            for j in z + 1..=b {
                path.push((lane, j, "north"));
            }
        }
        for i in lane + 1..=a {
            path.push((i, b, "west"));
        }
        if b > w {
            for j in (w..b).rev() {
                path.push((a, j, "south"));
            }
        } else {
            for j in b + 1..=w {
                path.push((a, j, "north"));
            }
        }
        let tower = u + 1 + i32::from(split);
        if a < tower {
            for i in a + 1..tower {
                path.push((i, w, "west"));
            }
        } else {
            for i in (tower + 1..a).rev() {
                path.push((i, w, "east"));
            }
        }
        let mut last = 0;
        let mut dust = false;
        for (k, &(i, j, from)) in path.iter().enumerate() {
            let corner = path.get(k + 1).is_some_and(|p| p.2 != from);
            if k + 1 == path.len()
                || !corner && (k == 0 || k - last >= 13 || i == lane && (j - z).abs() == 1)
            {
                self.rep((i, y, j), from);
                last = k;
                dust = false;
            } else {
                if dust && y > bottom && i == lane && j != z {
                    y -= 1;
                }
                self.put((i, y - 1, j), ROCK);
                self.wire((i, y, j));
                dust = true;
            }
        }
        assert_eq!(y, bottom, "{x},{z} to {u},{w}");
        assert_eq!((v - y) % 4, 0);
        for h in y..=v {
            self.put(
                (tower, h, w),
                match (h - y) % 4 {
                    1 => TORCH,
                    3 => "minecraft:redstone_torch[lit=false]",
                    _ => ROCK,
                },
            );
        }
        self.rep((tower - 1, v, w), "east");
        if split {
            self.put((u, v, w), ROCK);
        }
    }
}
pub fn build_gpu_mmio_128x128() -> BuiltTile {
    let mut t = integrated();
    let panel = display::make_panel(128, 128, true);
    for (p, s) in panel.blocks {
        t.put(on_gpu(p), turn(s));
    }
    for key in ["px", "py", "color", "clear", "plot"] {
        let name = match key {
            "clear" => "clear_strobe",
            "plot" => "plot_strobe",
            k => k,
        };
        let src = t.outputs.remove(key).unwrap();
        assert_eq!(src.len(), panel.inputs[name].len());
        for (b, (p, &q)) in src.into_iter().zip(&panel.inputs[name]).enumerate() {
            let i = 2 * b as i32;
            let q = on_gpu(q);
            t.blocks.remove(&q);
            let (lane, bend, bottom) = match key {
                // The last X track detours around the Y input towers.
                "px" => (-42 - i, if b == 6 { Some((374, -74)) } else { None }, 4),
                "py" => (-58 - i, Some((260 + i, -216 - i)), -1),
                "color" => (-74, Some((295, -230)), -1),
                "clear" => (-76, Some((353, -232)), -2),
                _ => (-78, Some((365, -234)), -2),
            };
            t.cable(p, q, lane, bend, bottom, key == "clear");
        }
    }
    t.finish("gpu_mmio_128x128", 376)
}
