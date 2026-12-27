use astra_gpu::*;
use mc_tick::{Pos, Simulation as TickEngine};
use mc_tick_jit::{NativeTickGraph as JitSim, TickGraph};
use nucleation_hdl::{pla::Build, verify::simulate};
use std::collections::BTreeMap;

// Full screen tests temporarily retain both simulation worlds and Cranelift
// compilation data. Keep them from competing for memory on the same host.
static FULL_SCREEN: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn check_face(t: &BuiltTile, w: i32, h: i32) {
    let (x0, y0, z0) = bulb(0, 0);
    let mut count = 0;
    for (&(x, y, z), state) in &t.blocks {
        if state.starts_with("minecraft:waxed_copper_bulb[") {
            count += 1;
            assert_eq!(z, z0);
            assert!((x0..x0 + w).contains(&x) && (y0..y0 + h).contains(&y));
        } else {
            assert!(z < z0, "obstruction at {x},{y},{z}");
        }
    }
    assert_eq!(count, w * h);
    for y in 0..h {
        for x in 0..w {
            assert_eq!(bulb(x, y), (x0 + x, y0 + y, z0));
            assert_eq!(gpu_bulb(x, y), bulb(x, y));
            let mut p = (x0 + x, y0 + y, z0 - 1);
            let end = (2 * x, 8 + 2 * y, 9 - 8 * (x % 2));
            for _ in 0..210 {
                if p == end {
                    break;
                }
                match t.blocks[&p].as_str() {
                    "minecraft:observer[facing=north,powered=false]" => p.2 -= 1,
                    "minecraft:observer[facing=east,powered=false]" => p.0 += 1,
                    "minecraft:observer[facing=west,powered=false]" => p.0 -= 1,
                    "minecraft:observer[facing=up,powered=false]" => p.1 += 1,
                    "minecraft:observer[facing=down,powered=false]" => p.1 -= 1,
                    other => panic!("broken observer path at {p:?} ({other})"),
                }
            }
            assert_eq!(p, end);
            assert!(t.blocks[&p].starts_with("minecraft:repeater["));
        }
    }
}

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
            | "minecraft:waxed_copper_bulb"
            | "minecraft:composter" => continue,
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
    let _guard = FULL_SCREEN.lock().unwrap_or_else(|e| e.into_inner());
    let (w, h) = (128, 128);
    let t = build_display(w, h);
    check_face(&t, w, h);
    let mut r = Rig::new(t);
    for j in 0..h {
        for i in 0..w {
            assert_eq!(r.read(bulb(i, j)), (false, false), "startup {i} {j}");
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
            r.run(512);
        } else {
            let p = bulb(x, y);
            let old = expected[(y * w + x) as usize];
            expected[(y * w + x) as usize] = c != 0;
            r.drive("plot_strobe", 1);
            let delay = pixel_latency_gt(x, y) as u64;
            if delay > 512 {
                r.run(512);
                r.drive("plot_strobe", 0);
                r.run(delay - 513);
            } else {
                r.run(delay - 1);
            }
            assert_eq!(r.read(p), (old, old), "early {x} {y} {delay}");
            r.run(1);
            assert_eq!(r.read(p), (c != 0, c != 0), "late {x} {y} {delay}");
            if delay <= 512 {
                r.run(512 - delay);
                r.drive("plot_strobe", 0);
                r.run(512);
            } else {
                r.run(1024 - delay);
            }
        }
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
    assert!(t.dims.0 <= 45 && t.dims.1 <= 69 && t.dims.2 <= 119 && t.blocks.len() < 27000);
    let pins = t.outputs.clone();
    let mut r = Rig::new(t);
    for i in 0..256 {
        r.drive("clk", 1);
        r.run(HALF_GT - r.delay);
        r.drive("angle", i);
        r.run(HALF_GT);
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
        self.run(24);
        self.drive("start", 0);
        self.run(HALF_GT - 24);
        self.drive("clk", 0);
        self.run(self.delay - 1);
        for p in pins {
            assert_eq!(self.word(p), 0);
        }
        self.run(1);
    }
    fn clock(&mut self) {
        self.drive("clk", 1);
        self.run(HALF_GT);
        self.drive("clk", 0);
        self.run(HALF_GT);
    }
}
#[test]
fn math() {
    let t = build_math_mmio();
    assert!(t.dims.0 <= 115 && t.dims.1 <= 69 && t.dims.2 <= 126 && t.blocks.len() < 84000);
    let pins = t.outputs.clone();
    let mut r = Rig::new(t);
    for (a, b) in [(256i16, 512i16), (-384, 640), (-1025, -5), (32767, -32768)] {
        r.drive("angle", 32);
        r.drive("mul_a", a as u16 as u32);
        r.drive("mul_b", b as u16 as u32);
        r.drive("start", 1);
        r.run(2 * HALF_GT);
        r.clock();
        r.drive("start", 0);
        r.run(2 * HALF_GT);
        for _ in 0..23 {
            r.clock();
        }
        r.sample(&[&pins["product"], &pins["sin"], &pins["cos"]]);
        assert_eq!(r.word(&pins["sin"]), 181);
        assert_eq!(r.word(&pins["cos"]), 181);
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
    assert!(t.dims.0 <= 140 && t.dims.1 <= 97 && t.dims.2 <= 140 && t.blocks.len() < 130000);
    let pins = t.outputs.clone();
    let mut r = Rig::new(t);
    let octants = [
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
        (64, -63),
        (-63, 32),
        (-2, 64),
    ];
    for e in octants
        .into_iter()
        .map(|(dx, dy)| [63, 63, 63 + dx, 63 + dy])
        .chain([
            [127, 0, 124, 5],
            [0, 127, 1, 126],
            [85, 42, 79, 43],
            [42, 85, 38, 83],
            [0, 0, 127, 127],
        ])
    {
        eprintln!("line {e:?}");
        for (p, v) in ["x0", "y0", "x1", "y1"].into_iter().zip(e) {
            r.drive(p, v as u32);
        }
        r.drive("start", 1);
        r.run(2 * HALF_GT);
        for (x, y) in golden(e) {
            r.sample(&[&pins["px"], &pins["py"], &pins["plot_strobe"]]);
            let actual = ["px", "py", "busy", "plot_strobe"].map(|n| r.word(&pins[n]));
            assert_eq!(actual, [x, y, 1, 1], "{e:?}");
            r.run(HALF_GT - r.delay);
        }
        r.clock();
        assert_eq!(r.word(&pins["busy"]), 0);
        assert_eq!(r.word(&pins["plot_strobe"]), 0);
    }
}
#[test]
fn small_panel() {
    let t = build_display(8, 8);
    check_face(&t, 8, 8);
    let mut r = Rig::new(t);
    for value in [1, 0] {
        r.drive("color", value);
        for n in 0..64 {
            r.drive("px", n % 8);
            r.drive("py", n / 8);
            let delay = pixel_latency_gt((n % 8) as i32, (n / 8) as i32) as u64;
            // Sample every game tick, including address changes, to catch
            // a neighbor briefly lighting and turning off before release.
            for tick in 1..=1536 {
                if tick == 513 {
                    r.drive("plot_strobe", 1);
                }
                if tick == 1025 {
                    r.drive("plot_strobe", 0);
                }
                r.run(1);
                for p in 0..64 {
                    let updated = p < n || p == n && tick >= 512 + delay;
                    let on = updated == (value == 1);
                    assert_eq!(
                        r.read(bulb((p % 8) as i32, (p / 8) as i32)),
                        (on, on),
                        "write {n}, tick {tick}, pixel {p}"
                    );
                }
            }
        }
    }
}
impl Rig {
    fn bus(&mut self, a: u32, v: Option<u32>) {
        self.drive("addr", a);
        self.drive("we", v.is_some() as u32);
        self.drive("wdata", v.unwrap_or(0));
        self.drive("re", v.is_none() as u32);
        self.run(HALF_GT);
        self.drive("clk", 1);
        self.run(HALF_GT);
        self.drive("clk", 0);
    }
    fn check_wall(&self, on: &[bool]) {
        for y in 0..128 {
            for x in 0..128 {
                let v = on[128 * y + x];
                assert_eq!(
                    self.read(gpu_bulb(x as i32, y as i32)),
                    (v, v),
                    "pixel {x},{y}"
                );
            }
        }
    }
}
#[test]
fn mmio() {
    let _guard = FULL_SCREEN.lock().unwrap_or_else(|e| e.into_inner());
    let t = build_gpu_mmio_128x128();
    check_face(&t, 128, 128);
    // Account for the new front separately so extra observers cannot
    // conceal a regression in the backing electronics.
    let fan = t
        .blocks
        .iter()
        .filter(|((_, _, z), s)| *z > 10 && s.starts_with("minecraft:observer["))
        .count();
    assert_eq!(fan, 128 * 128 * (65 + 64));
    assert!(t.blocks.len() - fan < 1_163_000);
    assert!(t.blocks.len() < 3_277_000);
    let (w, h, d) = t.dims;
    assert!(w < 350 && h < 280 && d <= 317);

    let pins = t.outputs.clone();
    let mut r = Rig::new(t);
    let read = |r: &mut Rig, a| {
        r.bus(a, None);
        r.word(&pins["rdata"])
    };
    let mut on = vec![false; 16384];
    let status = 0x01808000;
    assert_eq!(read(&mut r, 1), status);
    assert_eq!(read(&mut r, 6), 1);
    assert_eq!(read(&mut r, 16), 2);
    assert_eq!(read(&mut r, 17), 0);
    r.check_wall(&on);
    // A command occupies the registered request cycle, then one cycle per pixel.
    let draw = |r: &mut Rig, a, v, count| {
        r.bus(a, Some(v));
        for j in 1..=count + usize::from(a != 0 || v != 1) {
            assert_eq!(read(r, 1), status | 1, "command {a}:{v:x} cycle {j}");
            assert_eq!(r.word(&pins["busy"]), 1);
            assert_eq!(r.word(&pins["drawing"]), 1);
            assert_eq!(r.word(&pins["multiplying"]), 0);
        }
        assert_eq!(read(r, 1), status, "command {a}:{v:x} termination");
        assert_eq!(r.word(&pins["busy"]), 0);
        assert_eq!(r.word(&pins["drawing"]), 0);
        // The command has retired. Allow the last change to reach the face.
        r.run(DISPLAY_DRAIN_GT);
    };
    // Command fill uses current FB_COLOR. Exercise both polarities.
    for color in [1, 0] {
        r.bus(6, Some(color));
        draw(&mut r, 0, 1, 1);
        on.fill(color != 0);
        r.check_wall(&on);
    }
    r.bus(6, Some(1));
    let lines = [
        [64, 64, 124, 40],
        [63, 63, 68, 65],
        [63, 63, 65, 68],
        [63, 63, 61, 68],
        [63, 63, 58, 65],
        [63, 63, 58, 61],
        [63, 63, 61, 58],
        [63, 63, 65, 58],
        [63, 63, 68, 61],
        [37, 91, 44, 91],
        [44, 91, 37, 98],
        [37, 98, 37, 91],
        [127, 127, 127, 127],
    ];
    for (i, e) in lines.into_iter().enumerate() {
        let points = golden(e);
        let packed = e.map(|v| v as u8);
        eprintln!("drawing {e:?}");
        if i == 0 {
            for (j, c) in packed.into_iter().enumerate() {
                r.bus(2 + j as u32, Some(c.into()));
            }
            draw(&mut r, 0, 8, points.len());
        } else {
            draw(&mut r, 18, u32::from_le_bytes(packed), points.len());
        }
        for (x, y) in points {
            on[(y * 128 + x) as usize] = true;
        }
        r.check_wall(&on);
    }
    for a in 2..=5 {
        assert_eq!(read(&mut r, a), 127)
    }
    for (x, y, c) in [
        (37, 91, 0),
        (0, 0, 1),
        (127, 0, 1),
        (0, 127, 1),
        (37, 91, 1),
        (64, 64, 0),
    ] {
        draw(&mut r, 7, x | y << 8 | c << 16, 1);
        on[(128 * y + x) as usize] = c != 0;
        r.check_wall(&on);
    }
    assert_eq!(read(&mut r, 2), 64);
    assert_eq!(read(&mut r, 3), 64);
    assert_eq!(read(&mut r, 6), 0);
    r.bus(6, Some(1));
    draw(&mut r, 0, 4, 1);
    on[128 * 64 + 64] = true;
    r.check_wall(&on);
    // First section of firmware/golden/teapot_fast.trace, PC 0x40..0x534.
    // The host carries out the CPU's packing arithmetic on live GPU results.
    r.bus(8, Some(0));
    let u = (read(&mut r, 10) << 16).wrapping_add((read(&mut r, 9) + 4) >> 3);
    let v = ((read(&mut r, 10) + 4) >> 3).wrapping_sub(read(&mut r, 9) << 16);
    let mul_lo = |r: &mut Rig, b| {
        r.bus(13, Some(b));
        for _ in 0..42 {
            let product = read(r, 14);
            if r.word(&pins["busy"]) == 0 {
                return product;
            }
        }
        panic!("stalled on MUL_LO")
    };
    r.bus(12, Some(v));
    let offset = mul_lo(&mut r, 5);
    assert_eq!(offset, 0xa0);
    r.bus(12, Some(u));
    let pixel = |p: u32| (p >> 25) | (p & 0x7f00);
    let [[p, q], [s, t]] = [(-63i32, 0x810035d1), (-60, 0x8100328a)].map(|(scale, bias)| {
        let centre = mul_lo(&mut r, scale as u32).wrapping_add(bias);
        [pixel(centre - offset), pixel(centre + offset)]
    });
    for (line, expected) in [
        (p | q << 16, 0x36213521),
        (q | t << 16, 0x33223621),
        (t | s << 16, 0x31223322),
    ] {
        assert_eq!(line, expected);
        let points = golden(line.to_le_bytes().map(i32::from));
        draw(&mut r, 18, line, points.len());
        for (x, y) in points {
            on[(128 * y + x) as usize] = true
        }
        r.check_wall(&on);
    }
    for n in 1..=3 {
        r.bus(0, Some(2));
        assert_eq!(read(&mut r, 1), status | ((n & 1) << 1));
        assert_eq!(read(&mut r, 17), n);
        r.check_wall(&on);
    }
    for a in [0, 63, 64, 127, 128, 150, 191, 192, 255] {
        r.bus(8, Some(a));
        let angle = a as f64 * std::f64::consts::TAU / 256.;
        let [s, c] = [angle.sin(), angle.cos()].map(|v| (256. * v).round() as i32 as u32);
        for (port, expected) in [(10, c), (9, s), (11, (c << 16) | (s & 65535)), (8, a)] {
            assert_eq!(read(&mut r, port), expected, "angle {a} port {port}");
        }
    }
    for (a, b) in [
        (60i32, -132i32),
        (60, -220),
        (0x7ac5fe23, 60),
        (-1234567, -67123),
        (0x1040302, 0),
        (i32::MIN, i32::MAX),
        (-1, -1),
    ] {
        r.bus(12, Some(a as u32));
        r.bus(13, Some(b as u32));
        let prod = (a as i64) * (b as i64);
        let cycles = if b < 0 { 42 } else { 34 - b.leading_zeros() };
        for j in 1..=cycles {
            let w = read(&mut r, 14);
            assert_eq!(
                r.word(&pins["busy"]),
                u32::from(j != cycles),
                "{a} * {b} cycle {j}"
            );
            assert_eq!(r.word(&pins["multiplying"]), u32::from(j != cycles));
            assert_eq!(r.word(&pins["drawing"]), 0);
            if j == cycles {
                assert_eq!(w, prod as u32);
            }
        }
        assert_eq!(read(&mut r, 15), (prod >> 8) as u32);
        assert_eq!(read(&mut r, 12), a as u32);
        assert_eq!(read(&mut r, 13), b as u32);
    }
    r.drive("re", 0);
    r.run(r.delay);
    assert_eq!(r.word(&pins["rdata"]), 0);
    r.drive("re", 1);
    r.run(r.delay - 1);
    assert_eq!(r.word(&pins["rdata"]), 0);
    r.run(1);
    assert_eq!(r.word(&pins["rdata"]), u32::MAX);
    r.check_wall(&on);
}

// Replay the bus transactions in firmware/programs/dl04_gpu_lines.S. The CPU
// can park on the product load while GPU clocks continue. No operands or
// result bits are patched into the simulator between bus operations.
#[test]
fn dl04_bus_trace() {
    let _guard = FULL_SCREEN.lock().unwrap_or_else(|e| e.into_inner());
    let t = build_gpu_mmio_128x128();
    let pins = t.outputs.clone();
    let mut r = Rig::new(t);
    let mut on = vec![false; 16384];
    let read = |r: &mut Rig, word| {
        r.bus(word, None);
        r.word(&pins["rdata"])
    };
    let poll = |r: &mut Rig| {
        for _ in 0..66 {
            if read(r, 1) == 0x01808000 {
                return;
            }
        }
        panic!("GPU never retired the drawing operation")
    };
    r.bus(6, Some(0));
    r.bus(0, Some(1));
    poll(&mut r);
    r.bus(6, Some(1));
    for (x, y) in [
        (124, 40),
        (124, 88),
        (88, 124),
        (40, 124),
        (4, 88),
        (4, 40),
        (40, 4),
        (88, 4),
    ] {
        poll(&mut r);
        r.bus(18, Some(0x4040 | x << 16 | y << 24));
        for (u, v) in golden([64, 64, x as i32, y as i32]) {
            on[(128 * v + u) as usize] = true
        }
    }
    r.bus(8, Some(150));
    let sin = read(&mut r, 9);
    let cos = read(&mut r, 10);
    assert_eq!((sin as i32, cos as i32), (-132, -220));
    r.bus(12, Some(60));
    let [dy, dx] = [sin, cos].map(|operand| {
        r.bus(13, Some(operand));
        for _ in 0..68 {
            let product = read(&mut r, 15);
            if r.word(&pins["busy"]) == 0 {
                return product as i32;
            }
        }
        panic!("stalled on MUL_Q8")
    });
    assert_eq!((dx, dy), (-52, -31));
    poll(&mut r);
    r.bus(7, Some((0x14040 + dx + (dy << 8)) as u32));
    poll(&mut r);
    on[33 * 128 + 12] = true;
    r.bus(0, Some(2));
    assert_eq!(read(&mut r, 17), 1);
    r.check_wall(&on);
}

/// Extended panel qualification. Use the two-phase MMIO cadence at the
/// display pins. Each new pixel must still be dark one tick before its
/// own deadline. Check the entire frame after every column.
#[test]
#[ignore = "long sweep of all 16384 XY addresses in both engines"]
fn all_addresses() {
    let _guard = FULL_SCREEN.lock().unwrap_or_else(|e| e.into_inner());
    let mut r = Rig::new(build_display_128x128());
    let mut expected = vec![false; 128 * 128];
    r.drive("color", 1);
    r.run(512);
    for x in 0..128 {
        r.drive("px", x);
        let mut time = 0;
        let mut pending = std::collections::VecDeque::new();
        // Use Gray code to change only one Y decoder rail per request.
        for n in 0..128 {
            let y = n ^ (n >> 1);
            r.drive("py", y);
            for strobe in [1, 0] {
                let end = time + HALF_GT;
                while let Some(&(when, pos, on)) = pending.front() {
                    if when > end {
                        break;
                    }
                    r.run(when - time);
                    time = when;
                    assert_eq!(
                        r.read(pos),
                        (on, on),
                        "column {x}, tick {time}, bulb {pos:?}"
                    );
                    pending.pop_front();
                }
                r.run(end - time);
                time = end;
                r.drive("plot_strobe", strobe);
                if strobe == 1 {
                    let pos = bulb(x as i32, y as i32);
                    let when = time + u64::from(pixel_latency_gt(x as i32, y as i32));
                    pending.push_back((when - 1, pos, false));
                    pending.push_back((when, pos, true));
                }
            }
            expected[(y * 128 + x) as usize] = true;
        }
        for (when, pos, on) in pending {
            r.run(when - time);
            time = when;
            assert_eq!(
                r.read(pos),
                (on, on),
                "column {x}, tick {time}, bulb {pos:?}"
            );
        }
        r.run(512);
        r.check_wall(&expected);
        if x % 8 == 7 {
            eprintln!("verified {} columns", x + 1);
        }
    }
}

mod parity;
