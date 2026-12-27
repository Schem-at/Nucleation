use astra_gpu::*;
use mc_tick::{Pos, Simulation as TickEngine};
use mc_tick_jit::{NativeTickGraph as JitSim, TickGraph};
use nucleation_hdl::{pla::Build, verify::simulate};
use std::collections::BTreeMap;

fn check_placement(t: &BuiltTile) {
    for pins in t.inputs.values().chain(t.outputs.values()) {
        for pair in pins.windows(2) {
            let [(x, y, z), (u, v, w)] = [pair[0], pair[1]];
            assert!(matches!(
                ((x - u).abs(), (y - v).abs(), (z - w).abs()),
                (2, 0, 0) | (0, 2, 0) | (0, 0, 2)
            ));
        }
    }
    for (&(x, y, z), state) in &t.blocks {
        let base = state.split('[').next().unwrap();
        let p = match base {
            "minecraft:glass"
            | "minecraft:stone"
            | "minecraft:observer"
            | "minecraft:waxed_copper_bulb" => continue,
            "minecraft:redstone_wall_torch" if state.contains("facing=south") => (x, y, z - 1),
            "minecraft:redstone_wall_torch" if state.contains("facing=north") => (x, y, z + 1),
            "minecraft:redstone_wall_torch" if state.contains("facing=east") => (x - 1, y, z),
            "minecraft:redstone_wall_torch" if state.contains("facing=west") => (x + 1, y, z),
            "minecraft:redstone_torch"
            | "minecraft:repeater"
            | "minecraft:redstone_wire"
            | "minecraft:comparator"
            | "minecraft:lever" => (x, y - 1, z),
            _ => panic!("unexpected block {state}"),
        };
        let support = t.blocks.get(&p).map(String::as_str).unwrap_or("");
        assert!(
            matches!(support, "minecraft:stone" | "minecraft:glass")
                || support.starts_with("minecraft:observer["),
            "unsupported {state} at {x} {y} {z}"
        );
    }
}
struct Rig {
    delay: u64,
    sim: TickEngine,
    jit: JitSim,
    off: Point,
    input: BTreeMap<String, Vec<Point>>,
    state: BTreeMap<String, u32>,
}
impl Rig {
    fn new(t: BuiltTile) -> Self {
        eprintln!("{} {:?} {} blocks", t.name, t.dims, t.blocks.len());
        check_placement(&t);
        let build = Build {
            cells: t.blocks,
            ..Default::default()
        };
        let off = build.bounds().0;
        let sim = simulate(&build, 10000).unwrap().sim;
        assert!(sim.is_settled());
        drop(build);
        let graph = TickGraph::compile(&sim).unwrap();
        eprintln!("{} nodes", graph.node_count());
        let jit = JitSim::compile(graph, 1024).unwrap();
        assert!(jit.jit_node_count() > 0 && jit.code_bytes() > 0);
        Self {
            delay: t.latency_gt.into(),
            sim,
            jit,
            off,
            input: t.inputs,
            state: BTreeMap::new(),
        }
    }
    fn pos(&self, p: Point) -> Pos {
        Pos::new(p.0 - self.off.0, p.1 - self.off.1, p.2 - self.off.2)
    }
    fn drive(&mut self, key: &str, v: u32) {
        let old = self.state.insert(key.to_string(), v).unwrap_or(0);
        for (b, &p) in self.input[key].iter().enumerate() {
            if (v ^ old) >> b & 1 != 0 {
                let p = self.pos(p);
                self.sim.use_block(p);
                self.jit.use_block(p).unwrap();
            }
        }
    }
    fn run(&mut self, n: u64) {
        assert_eq!(self.sim.run(n), mc_tick::StopReason::Completed);
        self.jit.run(n);
    }
    fn desc(&self, p: Point) -> &str {
        self.sim
            .registry()
            .descriptor(self.sim.world().get(self.pos(p)))
            .unwrap()
    }
    fn read(&self, p: Point) -> (bool, bool) {
        let s = self.desc(p);
        (
            s.contains("lit=true") || s.contains("powered=true") && !s.contains("bulb"),
            match self.jit.read_pos(self.pos(p)).unwrap() {
                0 => false,
                15 => true,
                v => panic!("non-digital output {v} at {p:?}"),
            },
        )
    }
}
#[test]
fn panel() {
    let (w, h) = (128, 128);
    let mut r = Rig::new(build_display(w, h));
    for j in 0..h {
        for i in 0..w {
            assert_eq!(r.read(bulb(i, j)), (false, false));
        }
    }
    let mut expected = vec![false; (w * h) as usize];
    let probes = [
        (-1, -1, 0),
        (0, 0, 1),
        (1, 1, 1),
        (2, 2, 1),
        (127, 0, 1),
        (0, 127, 1),
        (127, 127, 1),
        (64, 64, 1),
        (37, 91, 1),
        (37, 91, 1),
        (37, 91, 0),
        (4, 5, 1),
        (7, 3, 1),
        (0, 0, 0),
        (-1, -1, 1),
    ];
    // The odd multiplier permutes all 128 rows while walking all columns.
    for (x, y, c) in probes
        .into_iter()
        .chain((0..128).map(|x| (x, (53 * x + 17) % 128, 1)))
        .chain([(-1, -1, 1)])
    {
        r.drive("px", x.max(0) as u32);
        r.drive("py", y.max(0) as u32);
        r.drive("color", c);
        r.run(512);
        if x < 0 {
            expected.fill(false);
            r.drive("clear_strobe", 1);
            r.run(512);
            r.drive("clear_strobe", 0);
        } else {
            let p = bulb(x, y);
            let old = expected[(y * w + x) as usize];
            expected[(y * w + x) as usize] = c != 0;
            r.drive("plot_strobe", 1);
            let delay = pixel_latency_gt(x, y) as u64;
            r.run(delay - 1);
            assert_eq!(r.read(p), (old, old), "early {x} {y} {delay}");
            r.run(1);
            assert_eq!(r.read(p), (c != 0, c != 0), "late {x} {y} {delay}");
            r.run(512 - delay);
            r.drive("plot_strobe", 0);
        }
        r.run(512);
        for j in 0..h {
            for i in 0..w {
                let v = expected[(j * w + i) as usize];
                assert_eq!(r.read(bulb(i, j)), (v, v), "at {i} {j}")
            }
        }
    }
}
impl Rig {
    fn word(&self, pins: &[Point]) -> u32 {
        let mut v = 0;
        for (b, &p) in pins.iter().enumerate() {
            let (a, c) = self.read(p);
            assert_eq!(a, c, "{p:?}");
            if a {
                v |= 1 << b
            }
        }
        v
    }
}
#[test]
fn rom() {
    let t = build_rom();
    let pins = t.outputs.clone();
    let mut r = Rig::new(t);
    for i in 0..256 {
        r.drive("clk", 1);
        r.run(300);
        r.drive("angle", i);
        r.run(3000);
        r.drive("clk", 0);
        r.run(r.delay - 1);
        for bus in pins.values() {
            assert_eq!(r.word(bus), 0);
        }
        r.run(1);
        let a = i as f64 * std::f64::consts::TAU / 256.;
        for (key, v) in [("sin", a.sin()), ("cos", a.cos())] {
            assert_eq!(
                r.word(&pins[key]) as i16,
                (256. * v).round() as i16,
                "{i} {key}"
            );
        }
    }
}
impl Rig {
    fn sample(&mut self, pins: &[&[Point]]) {
        self.drive("clk", 1);
        self.run(4000);
        self.drive("clk", 0);
        self.run(self.delay - 1);
        for p in pins {
            assert_eq!(self.word(p), 0);
        }
        self.run(1);
    }
    fn clock(&mut self) {
        self.drive("clk", 1);
        self.run(4000);
        self.drive("clk", 0);
        self.run(4000);
    }
}
#[test]
fn math() {
    let t = build_math_mmio();
    let pins = t.outputs.clone();
    let mut r = Rig::new(t);
    for (a, b) in [(256i16, 512i16), (-384, 640), (-1025, -5), (32767, -32768)] {
        r.drive("mul_a", a as u16 as u32);
        r.drive("mul_b", b as u16 as u32);
        r.drive("start", 1);
        r.run(4000);
        r.clock();
        r.drive("start", 0);
        r.run(4000);
        for _ in 0..23 {
            r.clock();
        }
        r.sample(&[&pins["product"]]);
        assert_eq!(
            r.word(&pins["product"]) as i16,
            ((a as i32 * b as i32) >> 8) as i16
        );
    }
}
fn golden([mut x, mut y, u, v]: [i32; 4]) -> Vec<(u32, u32)> {
    let dx = (u - x).abs();
    let dy = -(v - y).abs();
    let sx = (u - x).signum();
    let sy = (v - y).signum();
    let mut err = dx + dy;
    let mut points = vec![];
    loop {
        points.push((x as u32, y as u32));
        if x == u && y == v {
            return points;
        }
        let twice = err * 2;
        if twice >= dy {
            err += dy;
            x += sx
        }
        if twice <= dx {
            err += dx;
            y += sy
        }
    }
}
#[test]
fn bres() {
    let t = build_bresenham_unit();
    let pins = t.outputs.clone();
    let mut r = Rig::new(t);
    for (dx, dy) in [
        (5, 2),
        (2, 5),
        (0, 4),
        (-2, 5),
        (-5, 2),
        (-5, -2),
        (-2, -5),
        (2, -5),
        (5, -2),
        (4, 0),
        (-4, -4),
        (0, 0),
    ] {
        let e = [63, 63, 63 + dx, 63 + dy];
        eprintln!("line {e:?}");
        for (p, v) in ["x0", "y0", "x1", "y1"].into_iter().zip(e) {
            r.drive(p, v as u32);
        }
        r.drive("start", 1);
        r.run(4000);
        for (x, y) in golden(e) {
            r.sample(&[&pins["px"], &pins["py"], &pins["plot_strobe"]]);
            let actual = ["px", "py", "busy", "plot_strobe"].map(|n| r.word(&pins[n]));
            assert_eq!(actual, [x, y, 1, 1], "{e:?}");
            r.drive("start", 0);
            r.run(4000);
        }
        r.clock();
        assert_eq!(r.word(&pins["busy"]), 0);
        assert_eq!(r.word(&pins["plot_strobe"]), 0);
    }
}
#[test]
fn mmio() {
    let t = build_gpu_mmio_128x128();
    let pins = t.outputs.clone();
    let mut r = Rig::new(t);
    let mut expected = vec![false; 16384];
    for (addr, e, col) in [
        (0, [37, 91, 37, 91], 1),
        (0, [37, 91, 37, 91], 0),
        (1, [63, 63, 67, 64], 1),
        (1, [67, 64, 65, 67], 1),
        (1, [65, 67, 63, 63], 1),
        (2, [0; 4], 0),
    ] {
        let data = (col << 28)
            | e.iter()
                .enumerate()
                .map(|(i, &v)| (v as u32) << (7 * i))
                .sum::<u32>();
        eprintln!("cmd {addr} {e:?} {data:x}");
        r.drive("we", 1);
        r.drive("addr", addr);
        r.drive("wdata", data);
        r.run(6000);
        for (x, y) in golden(e) {
            let bus = |r: &Rig| {
                let px = (0..7).map(|b| (270 - 2 * b, -3, -454)).collect::<Vec<_>>();
                let py = (0..7).map(|b| (242 + 2 * b, 0, -537)).collect::<Vec<_>>();
                [r.word(&px), r.word(&py), r.word(&[(274, 4, -537)])]
            };
            let before = bus(&r);
            r.drive("clk", 1);
            r.run(ADDRESS_GT - 1);
            assert_eq!(bus(&r), before);
            r.run(1);
            if addr != 2 {
                assert_eq!(bus(&r), [x, y, col]);
            }
            r.run(6000 - ADDRESS_GT);
            r.drive("we", 0);
            r.drive("clk", 0);
            let control = [(256, 0, -537), (266, -3, -528)];
            r.run(STROBE_GT - 1);
            assert_eq!(r.word(&control), 0);
            r.run(1);
            assert_eq!(r.word(&control), if addr == 2 { 2 } else { 1 });
            r.run(6000 - STROBE_GT);
            if addr == 2 {
                expected.fill(false)
            } else {
                expected[(128 * y + x) as usize] = col != 0;
            }
            for j in 0..128 {
                for i in 0..128 {
                    let v = expected[(128 * j + i) as usize];
                    assert_eq!(
                        r.read(gpu_bulb(i, j)),
                        (v, v),
                        "at {i} {j}, writing {x} {y}"
                    )
                }
            }
            assert_eq!(r.word(&pins["busy"]), 1);
        }
        r.clock();
        assert_eq!(r.word(&pins["busy"]), 0);
    }
    r.drive("addr", 4);
    r.drive("wdata", 160);
    r.drive("we", 1);
    r.run(6000);
    r.clock();
    r.drive("we", 0);
    r.drive("re", 1);
    r.run(r.delay - 1);
    assert_eq!(r.word(&pins["rdata"]), 0);
    r.run(1);
    assert_eq!(r.word(&pins["rdata"]), 0xff4bff4b);
    r.drive("re", 0);
    r.run(r.delay);
    assert_eq!(r.word(&pins["rdata"]), 0);
    r.drive("addr", 3);
    r.drive("wdata", 0xfe800200);
    r.drive("we", 1);
    r.run(6000);
    r.clock();
    r.drive("we", 0);
    r.run(6000);
    for _ in 0..24 {
        assert_eq!(r.word(&pins["busy"]), 1);
        r.clock()
    }
    assert_eq!(r.word(&pins["busy"]), 0);
    r.drive("re", 1);
    r.run(r.delay - 1);
    assert_eq!(r.word(&pins["rdata"]), 0);
    r.run(1);
    assert_eq!(r.word(&pins["rdata"]), (-768i16) as u16 as u32);
}

#[test]
fn small_panel() {
    let mut r = Rig::new(build_display(5, 4));
    for value in [1, 0] {
        r.drive("color", value);
        for n in 0..20 {
            r.drive("px", n % 5);
            r.drive("py", n / 5);
            r.run(512);
            r.drive("plot_strobe", 1);
            r.run(512);
            r.drive("plot_strobe", 0);
            r.run(512);
            for p in 0..20 {
                let on = (p <= n) == (value == 1);
                assert_eq!(r.read(bulb((p % 5) as i32, (p / 5) as i32)), (on, on));
            }
        }
    }
}
