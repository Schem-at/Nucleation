use super::*;
/// Drive address/data on the low phase, sample at the next falling edge.
pub const HALF_GT: u64 = 200;

/// Conservative time for the last observer pulse after a drawing poll returns idle.
/// This only matters when inspecting the wall. MMIO can continue immediately.
pub const DISPLAY_DRAIN_GT: u64 = 320;

pub fn gpu_bulb(x: i32, y: i32) -> Point {
    bulb(x, y)
}

impl BuiltTile {
    fn cable(&mut self, (x, mut y, z): Point, (u, v, w): Point, lane: i32, turn: i32, clear: bool) {
        let mut path = Vec::new();
        for i in (lane..x).rev() {
            path.push((i, z, "east"))
        }
        for j in z + 1..=turn {
            path.push((lane, j, "north"))
        }
        for i in lane + 1..=u {
            path.push((i, turn, "west"))
        }
        for j in turn + 1..=w {
            path.push((u, j, "north"))
        }
        let mut last = 0;
        let mut dust = false;
        for (k, &(i, j, from)) in path.iter().enumerate() {
            let corner = path.get(k + 1).is_some_and(|p| p.2 != from);
            if k + 1 == path.len()
                || !corner && (k - last >= 13 || k == 0 || i == lane && j == z + 1)
            {
                self.rep((i, y, j), from);
                last = k;
                dust = false;
            } else {
                if dust && y > v && i >= lane && j > z && (!clear || y > 2 || j >= -28) {
                    y -= 1
                }
                self.put((i, y - 1, j), ROCK);
                self.wire((i, y, j));
                dust = true;
            }
        }
        assert_eq!(y, v, "cable {x} {z} to {u} {w}");
    }
}
pub fn build_gpu_mmio_128x128() -> BuiltTile {
    let mut t = integrated();
    // CMD_CLEAR broadcasts the stored colour. The standalone convenience
    // input forces zero and has its own pulse stretcher.
    let panel = display::make_panel(128, 128, true);
    for (p, s) in panel.blocks {
        t.put(p, s)
    }
    for (key, lane, step, turn) in [
        ("px", -46, -2, -112),
        ("py", -90, 2, -16),
        ("plot", -70, 0, -30),
        ("clear", -72, 0, -32),
        ("color", -74, 0, -34),
    ] {
        let name = match key {
            "clear" => "clear_strobe",
            "plot" => "plot_strobe",
            k => k,
        };
        let src = t.outputs.remove(key).unwrap();
        assert_eq!(src.len(), panel.inputs[name].len());
        for (b, (p, &q)) in src.into_iter().zip(&panel.inputs[name]).enumerate() {
            t.blocks.remove(&q);
            t.cable(
                p,
                q,
                lane + step * b as i32,
                turn + if key == "px" { 2 } else { -2 } * b as i32,
                key == "clear",
            )
        }
    }
    t.finish("gpu_mmio_128x128", 376)
}
